//! What the archive has: its packages, each with what it needs, read from
//! the archive's `Packages` lists and kept, a line a package, in a form
//! quicker to read again (see `compact`).

use std::collections::HashMap;

/// One thing a package needs: a package (or one another provides), with
/// a version wanted that is not looked at — every package comes from the
/// one release, which is made to fit together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// Each entry is a choice of packages, any one of which will do.
    pub depends: Vec<Vec<Need>>,
    pub provides: Vec<String>,
    pub filename: String,
    pub sha256: String,
    pub size: u64,
    /// In kilobytes, as the archive says.
    pub installed: u64,
    pub section: String,
    pub summary: String,
    pub essential: bool,
}

/// `a (>= 1), b | c:any` as choices.
pub fn needs(field: &str) -> Vec<Vec<Need>> {
    field
        .split(',')
        .map(|group| {
            group
                .split('|')
                .filter_map(|choice| {
                    let name = choice.trim().split([' ', '(']).next()?.split(':').next()?;
                    (!name.is_empty()).then(|| Need {
                        name: name.to_string(),
                    })
                })
                .collect::<Vec<_>>()
        })
        .filter(|group| !group.is_empty())
        .collect()
}

/// The packages in a `Packages` list.
pub fn parse(text: &str) -> Vec<Package> {
    let mut out = Vec::new();
    for stanza in text.split("\n\n") {
        let mut p = Package::default();
        let mut depends = String::new();
        let mut pre = String::new();
        for line in stanza.lines() {
            if line.starts_with(' ') || line.starts_with('\t') {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key {
                "Package" => p.name = value.to_string(),
                "Version" => p.version = value.to_string(),
                "Depends" => depends = value.to_string(),
                "Pre-Depends" => pre = value.to_string(),
                "Provides" => {
                    p.provides = needs(value).into_iter().flatten().map(|n| n.name).collect()
                }
                "Filename" => p.filename = value.to_string(),
                "SHA256" => p.sha256 = value.to_string(),
                "Size" => p.size = value.parse().unwrap_or(0),
                "Installed-Size" => p.installed = value.parse().unwrap_or(0),
                "Section" => p.section = value.to_string(),
                "Description" => p.summary = value.to_string(),
                "Essential" => p.essential = value == "yes",
                _ => {}
            }
        }
        if p.name.is_empty() || p.filename.is_empty() {
            continue;
        }
        p.depends = needs(&pre);
        p.depends.extend(needs(&depends));
        out.push(p);
    }
    out
}

/// One package as a line of the kept index, tabs between its fields.
pub fn compact(p: &Package) -> String {
    let depends = p
        .depends
        .iter()
        .map(|group| group.iter().map(|n| n.name.as_str()).collect::<Vec<_>>().join("|"))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        p.name,
        p.version,
        depends,
        p.provides.join(","),
        p.filename,
        p.sha256,
        p.size,
        p.installed,
        p.section,
        u8::from(p.essential),
        p.summary.replace('\t', " ")
    )
}

pub fn uncompact(line: &str) -> Option<Package> {
    let f: Vec<&str> = line.splitn(11, '\t').collect();
    if f.len() < 11 {
        return None;
    }
    Some(Package {
        name: f[0].into(),
        version: f[1].into(),
        depends: needs(f[2]),
        provides: f[3].split(',').filter(|s| !s.is_empty()).map(String::from).collect(),
        filename: f[4].into(),
        sha256: f[5].into(),
        size: f[6].parse().ok()?,
        installed: f[7].parse().ok()?,
        section: f[8].into(),
        essential: f[9] == "1",
        summary: f[10].into(),
    })
}

/// Every package there is, by name, and who provides each virtual one.
#[derive(Default)]
pub struct Index {
    pub packages: HashMap<String, Package>,
    pub providers: HashMap<String, Vec<String>>,
}

impl Index {
    /// From lists read in order: a later one's version of a package
    /// (an update, a security fix) takes the place of an earlier one's.
    pub fn from(all: impl IntoIterator<Item = Package>) -> Index {
        let mut index = Index::default();
        for p in all {
            index.packages.insert(p.name.clone(), p);
        }
        for p in index.packages.values() {
            for v in &p.provides {
                index.providers.entry(v.clone()).or_default().push(p.name.clone());
            }
        }
        for list in index.providers.values_mut() {
            list.sort();
        }
        index
    }

    pub fn get(&self, name: &str) -> Option<&Package> {
        self.packages.get(name)
    }

    /// `more`, where there is no package of the name.
    pub fn add_missing(&mut self, more: impl IntoIterator<Item = Package>) {
        for p in more {
            if self.packages.contains_key(&p.name) {
                continue;
            }
            for v in &p.provides {
                self.providers.entry(v.clone()).or_default().push(p.name.clone());
            }
            self.packages.insert(p.name.clone(), p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Package: git\nVersion: 1:2.51.0-1\nPre-Depends: libc6 (>= 2.34)\nDepends: libcurl3t64-gnutls (>= 7.56.1), perl, git-man (>> 1:2.51.0), liberror-perl | perl:any\nProvides: git-completion, git-core\nFilename: pool/main/g/git/git_2.51.0-1_amd64.deb\nSize: 4000000\nInstalled-Size: 40000\nSHA256: abc\nSection: vcs\nDescription: fast, scalable, distributed revision control system\n long text\n\nPackage: perl\nVersion: 5.40\nFilename: pool/main/p/perl/perl.deb\nSHA256: def\nSize: 1\n";

    #[test]
    fn a_list_is_read_with_what_each_needs() {
        let all = parse(SAMPLE);
        assert_eq!(all.len(), 2);
        let git = &all[0];
        assert_eq!(git.version, "1:2.51.0-1");
        assert_eq!(git.depends.len(), 5);
        assert_eq!(git.depends[0][0].name, "libc6");
        assert_eq!(
            git.depends[4].iter().map(|n| n.name.as_str()).collect::<Vec<_>>(),
            ["liberror-perl", "perl"]
        );
        assert_eq!(git.provides, ["git-completion", "git-core"]);
        assert_eq!(git.summary, "fast, scalable, distributed revision control system");
        let again = uncompact(&compact(git)).unwrap();
        assert_eq!(&again, git);
        let index = Index::from(all);
        assert_eq!(index.providers["git-core"], ["git"]);
    }
}

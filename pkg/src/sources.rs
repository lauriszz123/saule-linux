//! The makers' own archives: where the newer versions of an app that is
//! not in Ubuntu's archive come from (Claude, Chrome, Visual Studio Code).
//!
//! Which there are:
//!
//! - what is in /etc/apt/sources.list.d (`.list` and `.sources` files), as
//!   a maker's instructions have a line put there;
//! - the one an installed package brings. Its install script would write
//!   it there; pkg does not run those, but reads the line in it
//!   ([`in_script`]) and keeps it for as long as the package is installed
//!   (`sources/NAME` where pkg keeps what it knows);
//! - for a few packages, the one known here ([`KNOWN`]): for those
//!   installed before pkg read their scripts.
//!
//! An archive is read over HTTPS alone, and its lists are checked against
//! its Release file, as Ubuntu's are. It gives only what Ubuntu's archive
//! does not have: it can not put a library or a program of its own in the
//! place of the system's. Of its versions the newest is taken, and none
//! older than the one installed.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;

use crate::db::Db;
use crate::index::{self, Package};
use crate::layout::Layout;
use crate::{deb, net, release_hash};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// Without a slash at its end.
    pub base: String,
    pub suite: String,
    pub components: Vec<String>,
}

/// Packages whose maker's archive is known, for one installed before pkg
/// kept what their scripts say.
const KNOWN: [(&str, &str); 3] = [
    ("claude-desktop", "deb https://downloads.claude.ai/claude-desktop/apt/stable stable main"),
    ("google-chrome-stable", "deb https://dl.google.com/linux/chrome/deb stable main"),
    ("code", "deb https://packages.microsoft.com/repos/code stable main"),
];

/// A line of a `.list` file: `deb [arch=amd64 …] URL SUITE COMPONENT…`.
/// None for one that is not for this system: another architecture's,
/// sources, not over HTTPS, without components.
fn line(text: &str) -> Option<Source> {
    let rest = text.trim().strip_prefix("deb")?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let mut rest = rest.trim_start();
    if let Some(options) = rest.strip_prefix('[') {
        let (options, after) = options.split_once(']')?;
        for option in options.split_whitespace() {
            if let Some(kinds) = option.strip_prefix("arch=") {
                if !kinds.split(',').any(|k| k == "amd64") {
                    return None;
                }
            }
        }
        rest = after;
    }
    let words: Vec<&str> = rest.split('#').next()?.split_whitespace().collect();
    source(words.first()?, words.get(1)?, words.get(2..)?)
}

fn source(url: &str, suite: &str, components: &[&str]) -> Option<Source> {
    let plain = |t: &str| !t.is_empty() && !t.contains(['$', '"', '\'', '`']) && !t.contains("..");
    let base = url.trim_end_matches('/');
    if !base.starts_with("https://") || base.contains("ubuntu.com/") || components.is_empty() {
        return None;
    }
    if !plain(base) || !plain(suite) || !components.iter().all(|c| plain(c)) {
        return None;
    }
    Some(Source {
        base: base.to_string(),
        suite: suite.to_string(),
        components: components.iter().map(|c| c.to_string()).collect(),
    })
}

/// What a `.sources` file lists: `URIs:`, `Suites:`, `Components:`, in
/// stanzas.
fn stanzas(text: &str) -> Vec<Source> {
    let mut out = Vec::new();
    for stanza in text.split("\n\n") {
        let field = |name: &str| {
            stanza.lines().find_map(|l| {
                let (key, value) = l.trim().split_once(':')?;
                key.eq_ignore_ascii_case(name).then(|| value.trim().to_string())
            })
        };
        let off = field("Enabled").is_some_and(|v| v.eq_ignore_ascii_case("no") || v.eq_ignore_ascii_case("false"));
        let other = field("Architectures").is_some_and(|v| !v.split([' ', ',']).any(|a| a == "amd64"));
        let binary = field("Types").is_none_or(|v| v.split_whitespace().any(|t| t == "deb"));
        let (Some(urls), Some(suites), Some(components)) = (field("URIs"), field("Suites"), field("Components")) else {
            continue;
        };
        if off || other || !binary {
            continue;
        }
        let components: Vec<&str> = components.split_whitespace().collect();
        for url in urls.split_whitespace() {
            out.extend(suites.split_whitespace().filter_map(|suite| source(url, suite, &components)));
        }
    }
    out
}

/// The archive a package's install script registers: the line it writes,
/// with the script's own variables (`NAME="value"`) in their places.
pub fn in_script(script: &str) -> Option<Source> {
    let mut known: HashMap<String, String> = HashMap::new();
    let mut text = String::new();
    for l in script.lines().filter(|l| !l.trim_start().starts_with('#')) {
        let l = filled(l, &known);
        if let Some((name, value)) = l.trim().split_once('=') {
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                known.insert(name.to_string(), value.trim_matches(['"', '\'']).to_string());
            }
        }
        text.push_str(&l);
        text.push('\n');
    }
    let listed = text.lines().find_map(|l| {
        let at = l.find("deb ").filter(|at| *at == 0 || l[..*at].ends_with(['"', '\'', ' ', '\t']))?;
        line(l[at..].split(['"', '\'']).next()?)
    });
    listed.or_else(|| stanzas(&text).into_iter().next())
}

/// `$NAME` and `${NAME}` in `text`, where the name is known.
fn filled(text: &str, known: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let braced = after.starts_with('{');
        let name: String = after[usize::from(braced)..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let end = name.len() + 2 * usize::from(braced);
        match known.get(&name) {
            Some(value) if !braced || after[..end.min(after.len())].ends_with('}') => {
                out.push_str(value);
                rest = &after[end..];
            }
            _ => {
                out.push('$');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The archive the package `name` brings, kept while it is installed.
pub fn keep(layout: &Layout, name: &str, script: &str) -> io::Result<()> {
    let Some(s) = in_script(script) else {
        return Ok(());
    };
    let dir = layout.state().join("sources");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join(name), format!("deb {} {} {}\n", s.base, s.suite, s.components.join(" ")))
}

pub fn forget(layout: &Layout, name: &str) {
    let _ = fs::remove_file(layout.state().join("sources").join(name));
}

/// Whether the package `name` brings its maker's archive.
pub fn has(layout: &Layout, name: &str) -> bool {
    layout.state().join("sources").join(name).exists() || KNOWN.iter().any(|(n, _)| *n == name)
}

/// Every maker's archive there is to read, each once.
pub fn all(layout: &Layout, db: &Db) -> Vec<Source> {
    let mut out: Vec<Source> = Vec::new();
    let mut files: Vec<_> = fs::read_dir(layout.etc.join("apt/sources.list.d"))
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.sort();
    for file in files {
        let text = fs::read_to_string(&file).unwrap_or_default();
        match file.extension().and_then(|e| e.to_str()) {
            Some("list") => out.extend(text.lines().filter_map(line)),
            Some("sources") => out.extend(stanzas(&text)),
            _ => {}
        }
    }
    for name in db.installed.keys() {
        let kept = fs::read_to_string(layout.state().join("sources").join(name)).ok();
        let known = || KNOWN.iter().find(|(n, _)| n == name).map(|(_, l)| l.to_string());
        out.extend(kept.or_else(known).as_deref().and_then(line));
    }
    let mut each: Vec<Source> = Vec::new();
    for s in out {
        if !each.iter().any(|e| e.base == s.base && e.suite == s.suite) {
            each.push(s);
        }
    }
    each
}

/// What the makers' archives have, to go after Ubuntu's `ubuntu` in the
/// index: lines as there, of packages Ubuntu's does not have. An archive
/// that can't be read now is said, and what it had the last time is used:
/// one maker's server being away stops nothing else.
pub fn read(layout: &Layout, ubuntu: &str, say: bool) -> String {
    let lists = layout.state().join("lists");
    let mut newest: BTreeMap<String, Package> = BTreeMap::new();
    for s in all(layout, &Db::open(&layout.state())) {
        let host = s.base.trim_start_matches("https://").split('/').next().unwrap_or("").to_string();
        if say {
            println!("Reading {host}…");
        }
        let kept = lists.join(format!("maker_{}", &net::sha256(format!("{} {}", s.base, s.suite).as_bytes())[..16]));
        let text = match packages(&s) {
            Ok(text) => {
                let _ = fs::write(&kept, &text);
                text
            }
            Err(error) => {
                eprintln!("pkg: {error}");
                fs::read_to_string(&kept).unwrap_or_default()
            }
        };
        for p in text.lines().filter_map(index::uncompact) {
            if newest.get(&p.name).is_none_or(|had| compare(&p.version, &had.version) == Ordering::Greater) {
                newest.insert(p.name.clone(), p);
            }
        }
    }
    if newest.is_empty() {
        return String::new();
    }
    for l in ubuntu.lines() {
        if let Some((name, _)) = l.split_once('\t') {
            newest.remove(name);
        }
    }
    newest.values().map(|p| index::compact(p) + "\n").collect()
}

/// One archive's packages, a line each, with whole addresses.
fn packages(s: &Source) -> io::Result<String> {
    let dist = format!("{}/dists/{}", s.base, s.suite);
    let release = net::get(&format!("{dist}/InRelease")).or_else(|_| net::get(&format!("{dist}/Release")))?;
    let release = String::from_utf8_lossy(&release).into_owned();
    let mut out = String::new();
    for component in &s.components {
        let plain = format!("{component}/binary-amd64/Packages");
        let (wanted, hash) = [format!("{plain}.gz"), plain]
            .into_iter()
            .find_map(|path| release_hash(&release, &path).map(|hash| (path, hash)))
            .ok_or_else(|| io::Error::other(format!("{dist} has no packages for this computer in {component}")))?;
        let packed = net::get(&format!("{dist}/{wanted}"))?;
        if net::sha256(&packed) != hash {
            return Err(io::Error::other(format!("{dist}: the list of {component} is not what its Release says")));
        }
        let text = if wanted.ends_with(".gz") { deb::unpacked("x.gz", &packed)? } else { packed };
        for mut p in index::parse(&String::from_utf8_lossy(&text)) {
            p.filename = format!("{}/{}", s.base, p.filename.trim_start_matches("./"));
            out.push_str(&index::compact(&p));
            out.push('\n');
        }
    }
    Ok(out)
}

/// Whether a package comes from its maker's archive.
pub fn is_makers(p: &Package) -> bool {
    p.filename.starts_with("https://")
}

/// Whether `p` is to take the place of the `installed` version: Ubuntu's
/// where it is another one (what the archive has now is right), a maker's
/// where it is newer (one downloaded by hand can be ahead of the archive).
pub fn replaces(p: &Package, installed: &str) -> bool {
    if is_makers(p) {
        compare(&p.version, installed) == Ordering::Greater
    } else {
        p.version != installed
    }
}

/// Two versions in Debian's order: `[EPOCH:]UPSTREAM[-REVISION]`.
pub fn compare(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| {
        let (epoch, rest) = v.split_once(':').unwrap_or(("0", v));
        let (upstream, revision) = rest.rsplit_once('-').unwrap_or((rest, ""));
        (epoch.parse::<u64>().unwrap_or(0), upstream.to_string(), revision.to_string())
    };
    let (a, b) = (parts(a), parts(b));
    a.0.cmp(&b.0).then_with(|| part(&a.1, &b.1)).then_with(|| part(&a.2, &b.2))
}

/// Text and numbers in turns: in text `~` comes before the end, the end
/// before letters, and letters before anything else.
fn part(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    let rank = |c: Option<&u8>| match c {
        Some(b'~') => -1,
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(c) if c.is_ascii_alphabetic() => i32::from(*c),
        Some(c) => i32::from(*c) + 256,
    };
    while i < a.len() || j < b.len() {
        while a.get(i).is_some_and(|c| !c.is_ascii_digit()) || b.get(j).is_some_and(|c| !c.is_ascii_digit()) {
            let order = rank(a.get(i)).cmp(&rank(b.get(j)));
            if order != Ordering::Equal {
                return order;
            }
            i += 1;
            j += 1;
        }
        let number = |s: &[u8], at: &mut usize| {
            let start = *at;
            while s.get(*at).is_some_and(u8::is_ascii_digit) {
                *at += 1;
            }
            let digits = s[start.min(s.len())..(*at).min(s.len())].iter().skip_while(|c| **c == b'0').copied().collect::<Vec<u8>>();
            (digits.len(), digits)
        };
        let order = number(a, &mut i).cmp(&number(b, &mut j));
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Installed;

    fn s(base: &str, suite: &str, components: &[&str]) -> Source {
        source(base, suite, components).unwrap()
    }

    #[test]
    fn a_line_is_read() {
        let claude = s("https://downloads.claude.ai/claude-desktop/apt/stable", "stable", &["main"]);
        assert_eq!(line("deb [arch=amd64,arm64 signed-by=/k.asc] https://downloads.claude.ai/claude-desktop/apt/stable stable main"), Some(claude));
        assert_eq!(line("deb https://a.b/deb/ stable main extra # why").unwrap().components, ["main", "extra"]);
        for not in [
            "",
            "# deb https://a.b stable main",
            "deb-src https://a.b stable main",
            "deb [arch=arm64] https://a.b stable main",
            "deb http://a.b stable main",
            "deb https://a.b ./",
            "deb https://archive.ubuntu.com/ubuntu resolute main",
            "deb https://a.b $SUITE main",
        ] {
            assert_eq!(line(not), None, "{not}");
        }
    }

    #[test]
    fn a_sources_file_is_read() {
        let text = "Types: deb\nURIs: https://packages.microsoft.com/repos/code\nSuites: stable\nComponents: main\nArchitectures: amd64,arm64\n\nEnabled: no\nURIs: https://a.b\nSuites: x\nComponents: main\n";
        assert_eq!(stanzas(text), [s("https://packages.microsoft.com/repos/code", "stable", &["main"])]);
    }

    #[test]
    fn a_script_s_archive_is_found() {
        let claude = "APT_REPO_URL=\"https://downloads.claude.ai/claude-desktop/apt/stable\"\nAPT_SUITE=\"stable\"\nAPT_COMPONENT=\"main\"\n# deb https://wrong.example stable main\nf() {\n  cat > \"$APT_SOURCES\" <<EOF\ndeb [arch=amd64,arm64 signed-by=/k.asc] $APT_REPO_URL ${APT_SUITE} $APT_COMPONENT\nEOF\n}\n";
        assert_eq!(in_script(claude), line(KNOWN[0].1));
        let chrome = "REPOCONFIG=\"deb [arch=amd64] https://dl.google.com/linux/chrome/deb/ stable main\"\n";
        assert_eq!(in_script(chrome), line(KNOWN[1].1));
        let code = "\t\techo \"### made\nTypes: deb\nURIs: https://packages.microsoft.com/repos/code\nSuites: stable\nComponents: main\n\" > $CODE\n";
        assert_eq!(in_script(code), line(KNOWN[2].1));
        assert_eq!(in_script("ldconfig\necho installed the deb package\nx=\"$NOT_KNOWN\"\n"), None);
    }

    #[test]
    fn versions_are_in_debian_s_order() {
        for (older, newer) in [
            ("20.9999.3", "20.10192.1"),
            ("20.10192.0", "20.10192.1"),
            ("1.0~beta", "1.0"),
            ("1.0", "1.0a"),
            ("9.0", "1:0.1"),
            ("1.2-1", "1.2-1ubuntu1"),
            ("1.2-9", "1.2-10"),
            ("1.0", "1.0.1"),
        ] {
            assert_eq!(compare(older, newer), Ordering::Less, "{older} {newer}");
            assert_eq!(compare(newer, older), Ordering::Greater, "{newer} {older}");
        }
        assert_eq!(compare("1.01", "1.1"), Ordering::Equal);
        assert_eq!(compare("", ""), Ordering::Equal);
    }

    #[test]
    fn a_maker_s_older_version_replaces_nothing() {
        let mut p = Package { version: "2".into(), filename: "https://a.b/x.deb".into(), ..Package::default() };
        assert!(replaces(&p, "1"));
        assert!(!replaces(&p, "2") && !replaces(&p, "3"));
        p.filename = "pool/x.deb".into();
        assert!(replaces(&p, "3") && !replaces(&p, "2"));
    }

    #[test]
    fn an_installed_package_s_archive_is_read_and_goes_with_it() {
        let root = std::env::temp_dir().join(format!("pkg-sources-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let layout = Layout::into(&root);
        fs::create_dir_all(layout.etc.join("apt/sources.list.d")).unwrap();
        fs::write(layout.etc.join("apt/sources.list.d/x.list"), "deb https://x.y stable main\n").unwrap();
        let mut db = Db::open(&layout.state());
        let bases = |db: &Db| all(&layout, db).into_iter().map(|s| s.base).collect::<Vec<_>>();
        keep(&layout, "tool", "deb https://t.t stable main").unwrap();
        assert_eq!(bases(&db), ["https://x.y"]);
        for name in ["tool", "claude-desktop"] {
            db.installed.insert(name.into(), Installed { version: "1".into(), asked: true });
        }
        assert_eq!(bases(&db), ["https://x.y", "https://downloads.claude.ai/claude-desktop/apt/stable", "https://t.t"]
            .iter().map(|t| t.to_string()).collect::<Vec<_>>());
        forget(&layout, "tool");
        assert_eq!(bases(&db).len(), 2);
        let _ = fs::remove_dir_all(&root);
    }
}

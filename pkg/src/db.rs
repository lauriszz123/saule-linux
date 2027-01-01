//! What is installed: a line a package in `installed` (its name, version,
//! and whether it was asked for or came because another needed it), and
//! in `files/NAME` what it put where. Of one installed from its file, not
//! from an archive, `kept/NAME` has what it said of itself, as a line of
//! the index: nothing else says what it needs.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::index::{self, Package};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub version: String,
    pub asked: bool,
}

pub struct Db {
    pub dir: PathBuf,
    pub installed: BTreeMap<String, Installed>,
}

impl Db {
    pub fn open(dir: &Path) -> Db {
        let mut installed = BTreeMap::new();
        if let Ok(text) = fs::read_to_string(dir.join("installed")) {
            for line in text.lines() {
                let f: Vec<&str> = line.split('\t').collect();
                if f.len() >= 3 {
                    installed.insert(
                        f[0].to_string(),
                        Installed {
                            version: f[1].to_string(),
                            asked: f[2] == "asked",
                        },
                    );
                }
            }
        }
        Db {
            dir: dir.to_path_buf(),
            installed,
        }
    }

    pub fn save(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let mut text = String::new();
        for (name, i) in &self.installed {
            let how = if i.asked { "asked" } else { "needed" };
            text.push_str(&format!("{name}\t{}\t{how}\n", i.version));
        }
        let part = self.dir.join("installed.part");
        fs::write(&part, text)?;
        fs::rename(part, self.dir.join("installed"))
    }

    pub fn files(&self, name: &str) -> Vec<PathBuf> {
        fs::read_to_string(self.dir.join("files").join(name))
            .unwrap_or_default()
            .lines()
            .map(PathBuf::from)
            .collect()
    }

    pub fn set_files(&self, name: &str, files: &[PathBuf]) -> io::Result<()> {
        let dir = self.dir.join("files");
        fs::create_dir_all(&dir)?;
        let text: String = files.iter().map(|p| format!("{}\n", p.display())).collect();
        fs::write(dir.join(name), text)
    }

    /// What the package `p`, installed from its file, says of itself.
    pub fn keep(&self, p: &Package) -> io::Result<()> {
        let dir = self.dir.join("kept");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(&p.name), index::compact(p) + "\n")
    }

    /// The packages installed from their files.
    pub fn kept(&self) -> Vec<Package> {
        let names = self.installed.keys();
        names.filter_map(|name| index::uncompact(fs::read_to_string(self.dir.join("kept").join(name)).ok()?.trim_end_matches('\n'))).collect()
    }

    pub fn forget(&mut self, name: &str) {
        self.installed.remove(name);
        let _ = fs::remove_file(self.dir.join("kept").join(name));
        let _ = fs::remove_file(self.dir.join("files").join(name));
    }
}

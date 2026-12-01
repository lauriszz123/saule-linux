//! Where a package's files go.
//!
//! On a running system (`Layout::live`): what goes in /usr goes in /usr,
//! over which the data disk's /data/system/usr is laid (init's
//! `software.rs`), so it lands on the disk; /etc and /var go to the disk
//! too, under /data/system, and are linked into /etc where nothing is.
//! A command is linked into /bin or /sbin where nothing is, as
//! `#!/bin/bash` expects.
//!
//! Into a folder (`Layout::into`, for the installer and the image's
//! build): the same folders under it, with nothing linked.

use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Layout {
    pub usr: PathBuf,
    pub etc: PathBuf,
    pub var: PathBuf,
    pub opt: PathBuf,
    /// Linked into, where nothing is: /etc, /opt, and /bin and /sbin.
    pub live: bool,
}

pub const SYSTEM: &str = "/data/system";

impl Layout {
    pub fn live() -> Layout {
        let system = Path::new(SYSTEM);
        Layout {
            usr: PathBuf::from("/usr"),
            etc: system.join("etc"),
            var: system.join("var"),
            opt: system.join("opt"),
            live: true,
        }
    }

    pub fn into(root: &Path) -> Layout {
        Layout {
            usr: root.join("usr"),
            etc: root.join("etc"),
            var: root.join("var"),
            opt: root.join("opt"),
            live: false,
        }
    }

    /// Where pkg keeps what it knows: the lists, what is installed.
    pub fn state(&self) -> PathBuf {
        self.var.join("lib/pkg")
    }

    pub fn cache(&self) -> PathBuf {
        self.var.join("cache/pkg")
    }

    /// Where a path in a package (`./usr/bin/git`, `./etc/gitconfig`,
    /// `./bin/zsh`, an absolute link's target) goes; nil for a path that
    /// leaves the package's own folders (`../`), or the package's root.
    pub fn place(&self, inside: &Path) -> Option<PathBuf> {
        let mut parts: Vec<String> = Vec::new();
        for part in inside.components() {
            match part {
                Component::Normal(name) => parts.push(name.to_string_lossy().into_owned()),
                Component::CurDir | Component::RootDir => {}
                Component::ParentDir | Component::Prefix(_) => return None,
            }
        }
        let first = parts.first()?.clone();
        let rest: PathBuf = parts[1..].iter().collect();
        let base = match first.as_str() {
            "usr" => self.usr.clone(),
            // Packages from before /usr was merged: the same place.
            "bin" => self.usr.join("bin"),
            "sbin" => self.usr.join("sbin"),
            "lib" => self.usr.join("lib"),
            "lib32" => self.usr.join("lib32"),
            "lib64" => self.usr.join("lib64"),
            "etc" => self.etc.clone(),
            "var" => self.var.clone(),
            "opt" => self.opt.clone(),
            // A system's own folders a package has no business in.
            _ => return None,
        };
        Some(if rest.as_os_str().is_empty() { base } else { base.join(rest) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_s_paths_go_to_their_places() {
        let l = Layout::into(Path::new("/t"));
        assert_eq!(l.place(Path::new("./usr/bin/git")), Some(PathBuf::from("/t/usr/bin/git")));
        assert_eq!(l.place(Path::new("./bin/zsh")), Some(PathBuf::from("/t/usr/bin/zsh")));
        assert_eq!(l.place(Path::new("./etc/zsh/zshrc")), Some(PathBuf::from("/t/etc/zsh/zshrc")));
        assert_eq!(l.place(Path::new("./usr/../etc/x")), None);
        assert_eq!(l.place(Path::new("./boot/vmlinuz")), None);
        assert_eq!(l.place(Path::new("./")), None);
        let live = Layout::live();
        assert_eq!(live.place(Path::new("./usr/lib/x.so")), Some(PathBuf::from("/usr/lib/x.so")));
        assert_eq!(live.place(Path::new("./etc/ssh/ssh_config")), Some(PathBuf::from("/data/system/etc/ssh/ssh_config")));
    }
}

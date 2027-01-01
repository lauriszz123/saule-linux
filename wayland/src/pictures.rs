//! The pictures copied last, each a file the window manager can read: its
//! clipboard history shows them, and gives one back to be pasted.
//!
//! It is another account than the person's, with no group of theirs in
//! common, so the files are in /tmp and readable by all, each under a name
//! nobody can guess in a folder nobody can list: only who is told a file's
//! name has it. In memory like all of /tmp, so there are a few at most, and
//! none is large; they go with the bridge.

use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// How many are kept, and how large they may be together, and one alone.
const MOST: usize = 5;
const ROOM: usize = 24 << 20;
pub const LARGEST: usize = 12 << 20;

#[derive(Default)]
pub struct Pictures {
    folder: Option<PathBuf>,
    /// Oldest first, with their sizes.
    kept: Vec<(PathBuf, usize)>,
}

impl Pictures {
    /// Keep `png`: its file.
    pub fn keep(&mut self, png: &[u8]) -> Option<PathBuf> {
        if png.len() > LARGEST || !png.starts_with(b"\x89PNG\r\n") {
            return None;
        }
        while self.kept.len() >= MOST || self.kept.iter().map(|(_, size)| size).sum::<usize>() + png.len() > ROOM {
            let (oldest, _) = self.kept.remove(0);
            let _ = fs::remove_file(oldest);
        }
        if self.folder.is_none() {
            let folder = std::env::temp_dir().join(format!("saule-copied-{}", unguessed()?));
            DirBuilder::new().mode(0o700).create(&folder).ok()?;
            self.folder = Some(folder);
        }
        let folder = self.folder.as_ref()?;
        fs::set_permissions(folder, Permissions::from_mode(0o711)).ok()?;
        let path = folder.join(format!("{}.png", unguessed()?));
        let mut file = File::options().write(true).create_new(true).mode(0o644).open(&path).ok()?;
        file.write_all(png).ok()?;
        self.kept.push((path.clone(), png.len()));
        Some(path)
    }

    pub fn any(&self) -> bool {
        !self.kept.is_empty()
    }

    /// Whether `path` is one of these.
    pub fn has(&self, path: &Path) -> bool {
        self.kept.iter().any(|(kept, _)| kept == path)
    }
}

impl Drop for Pictures {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = fs::remove_dir_all(folder);
        }
    }
}

fn unguessed() -> Option<String> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom").ok()?.read_exact(&mut bytes).ok()?;
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_are_kept_where_only_who_is_told_finds_them() {
        let png = |size: usize| [b"\x89PNG\r\n".to_vec(), vec![0; size]].concat();
        let mut pictures = Pictures::default();
        assert_eq!(pictures.keep(b"not one"), None);
        assert_eq!(pictures.keep(&png(LARGEST)), None);
        assert!(!pictures.any());
        let first = pictures.keep(&png(10)).unwrap();
        let folder = first.parent().unwrap().to_path_buf();
        assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o711);
        assert!(pictures.has(&first) && !pictures.has(&folder.join("other.png")));
        let large = pictures.keep(&png(LARGEST - 10)).unwrap();
        pictures.keep(&png(LARGEST - 10)).unwrap();
        assert!(!first.exists() && large.exists());
        for _ in 0..MOST {
            pictures.keep(&png(10)).unwrap();
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), MOST);
        drop(pictures);
        assert!(!folder.exists());
    }
}

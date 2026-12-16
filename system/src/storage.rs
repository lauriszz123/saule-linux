//! What the disks hold, for Settings' Storage: the apps, each person's
//! documents and settings. The window manager, which shows it, runs as
//! its own account and can read none of a person's home (0710), nor
//! where apps from Flathub and Ubuntu are installed: so it is counted
//! here, as root, when asked (`storage`), at most every `AGAIN`, beside
//! everything else and at the lowest priority there is.
//!
//! In `storage`, a line a place counted, tabs between:
//!
//!   apps|documents|settings  PATH  BYTES
//!
//! A place's bytes are what it takes on its disk, as `du` counts them: a
//! file linked in several places once (Flathub's apps are such links to
//! its repository), links not followed, other file systems not entered.
//! Documents are a home but for its settings, the apps installed in it
//! and its caches.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::files;

/// How long one count stays good.
const AGAIN: Duration = Duration::from_secs(30);

/// Where things are on Saule Linux.
pub struct Places {
    /// Saule's own apps, where `/bin/apps` leads.
    pub apps: Option<PathBuf>,
    /// What is installed beside the system (`/data/system`).
    pub system: PathBuf,
    /// The people's homes (`/data/home`).
    pub homes: PathBuf,
}

impl Places {
    fn here() -> Places {
        Places {
            apps: fs::canonicalize("/bin/apps").ok(),
            system: PathBuf::from("/data/system"),
            homes: PathBuf::from("/data/home"),
        }
    }
}

/// The window manager's own account: its home is no one's documents.
const SESSION: &str = "display";

/// In a home, what is not its documents: settings, apps, caches.
const SETTINGS: &str = ".config/saule";
const HOME_APPS: &str = ".local/share/flatpak";
const CACHE: &str = ".cache";

pub struct Storage {
    asked: mpsc::Sender<()>,
}

pub fn start() -> Storage {
    let (asked, wanted) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        lowest_priority();
        let mut counted: Option<Instant> = None;
        while wanted.recv().is_ok() {
            // Asked several times while counting: once is enough.
            while wanted.try_recv().is_ok() {}
            if counted.is_some_and(|at| at.elapsed() < AGAIN) {
                continue;
            }
            files::say("storage", &count(&Places::here()));
            counted = Some(Instant::now());
        }
    });
    Storage { asked }
}

impl Storage {
    pub fn ask(&self) {
        let _ = self.asked.send(());
    }
}

/// Counted only when nothing else wants the processor or the disk.
fn lowest_priority() {
    // SAFETY: plain system calls on this thread alone.
    unsafe {
        let thread = libc::gettid();
        libc::setpriority(libc::PRIO_PROCESS, thread as libc::id_t, 19);
        // IOPRIO_WHO_PROCESS, IOPRIO_CLASS_IDLE.
        libc::syscall(libc::SYS_ioprio_set, 1, thread, 3 << 13);
    }
}

/// Every place counted, as `storage` has them.
pub fn count(places: &Places) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut lines = Vec::new();
    let mut say = |kind: &str, path: &Path, bytes: u64| {
        lines.push(format!("{kind}\t{}\t{bytes}", path.display()));
    };
    if let Some(apps) = &places.apps {
        say("apps", apps, used(apps, &[], &mut seen));
    }
    for place in ["usr", "opt", "var/lib/flatpak"] {
        let path = places.system.join(place);
        if path.exists() {
            say("apps", &path, used(&path, &[], &mut seen));
        }
    }
    let mut homes: Vec<PathBuf> = fs::read_dir(&places.homes)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    homes.sort();
    for home in homes {
        let own = fs::symlink_metadata(&home).is_ok_and(|meta| meta.is_dir());
        if !own || home.file_name().is_some_and(|name| name == SESSION) {
            continue;
        }
        let settings = home.join(SETTINGS);
        let apps = home.join(HOME_APPS);
        if apps.exists() {
            say("apps", &apps, used(&apps, &[], &mut seen));
        }
        if settings.exists() {
            say("settings", &settings, used(&settings, &[], &mut seen));
        }
        let not = [settings, apps, home.join(CACHE)];
        say("documents", &home, used(&home, &not, &mut seen));
    }
    lines
}

/// What everything under `root` takes on its disk, but what is under
/// `not` and what `seen` has counted already.
fn used(root: &Path, not: &[PathBuf], seen: &mut HashSet<(u64, u64)>) -> u64 {
    let Ok(top) = fs::symlink_metadata(root) else {
        return 0;
    };
    let device = top.dev();
    let mut total = 0;
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        if not.contains(&path) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.dev() != device {
            continue;
        }
        if meta.nlink() > 1 && !meta.is_dir() && !seen.insert((meta.dev(), meta.ino())) {
            continue;
        }
        total += meta.blocks() * 512;
        if meta.is_dir() {
            if let Ok(entries) = fs::read_dir(&path) {
                pending.extend(entries.flatten().map(|entry| entry.path()));
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("saule-storage-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; bytes]).unwrap();
    }

    fn bytes_of(lines: &[String], kind: &str, ends: &str) -> u64 {
        lines
            .iter()
            .find(|line| line.starts_with(&format!("{kind}\t")) && line.split('\t').nth(1).unwrap().ends_with(ends))
            .map(|line| line.rsplit('\t').next().unwrap().parse().unwrap())
            .unwrap_or_else(|| panic!("no {kind} {ends} in {lines:?}"))
    }

    #[test]
    fn a_home_is_counted_as_documents_settings_and_apps_apart() {
        let root = folder("homes");
        let home = root.join("home/lrc");
        file(&home.join("Documents/thesis.txt"), 200_000);
        file(&home.join(".config/saule/settings.toml"), 40_000);
        file(&home.join(".local/share/flatpak/app/x/files/bin"), 600_000);
        file(&home.join(".cache/thumbs/a.png"), 900_000);
        file(&root.join("home/display/.cache/flight.log"), 900_000);
        let places = Places { apps: None, system: root.join("system"), homes: root.join("home") };
        let lines = count(&places);
        let documents = bytes_of(&lines, "documents", "/lrc");
        assert!((200_000..300_000).contains(&documents), "{lines:?}");
        assert!((40_000..60_000).contains(&bytes_of(&lines, "settings", "/saule")));
        assert!((600_000..700_000).contains(&bytes_of(&lines, "apps", "/flatpak")));
        assert!(!lines.iter().any(|line| line.contains("/display")), "{lines:?}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_linked_twice_is_counted_once_and_links_are_not_followed() {
        let root = folder("links");
        let apps = root.join("apps");
        file(&root.join("system/var/lib/flatpak/repo/objects/big"), 1_000_000);
        fs::create_dir_all(root.join("system/var/lib/flatpak/app")).unwrap();
        fs::hard_link(
            root.join("system/var/lib/flatpak/repo/objects/big"),
            root.join("system/var/lib/flatpak/app/big"),
        )
        .unwrap();
        fs::create_dir_all(&apps).unwrap();
        std::os::unix::fs::symlink(root.join("system"), apps.join("elsewhere")).unwrap();
        let places = Places { apps: Some(apps), system: root.join("system"), homes: root.join("home") };
        let lines = count(&places);
        let flathub = bytes_of(&lines, "apps", "/flatpak");
        assert!((1_000_000..1_100_000).contains(&flathub), "{lines:?}");
        assert!(bytes_of(&lines, "apps", "/apps") < 10_000, "{lines:?}");
        let _ = fs::remove_dir_all(root);
    }
}

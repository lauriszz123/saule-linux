//! What lies on the person's desktop: how many files, and that they
//! changed.
//!
//! The files of `~/Desktop` are shown over the wallpaper by Files, which
//! the window manager starts while there are any. The window manager runs
//! as an account of its own and can't look in the person's home, and Files
//! is not running where the desktop is empty, so this looks: it makes the
//! folder where there is none, and waits on it (inotify), asleep until
//! something in it changes. It says, in `desktop`:
//!
//!   items N    how many files and folders are shown there; hidden ones
//!              (`.name`) are not
//!   round N    goes up with every change, for Files to look again
//!
//! The names are not said: they are the person's.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::files::{self, Reach};

/// The folder's name in a home, as Files and the Linux apps have it.
const NAME: &str = "Desktop";

/// How long a change is given to become the whole change: many files
/// copied there are one round or a few, not one each.
const SETTLE: Duration = Duration::from_millis(150);

/// How long between two looks for a home that isn't made yet.
const HOME: Duration = Duration::from_secs(2);

/// How many times a folder that can't be watched is tried, a second apart
/// at first and longer each time, before this gives up.
const TRIES: u32 = 12;

/// Watch the desktop of the person called `name`, whose ids are `ids`.
pub fn start(name: String, ids: (u32, u32)) {
    std::thread::spawn(move || {
        let home = home_of(|| home_in(Path::new("/"), &name), std::thread::sleep);
        let folder = home.join(NAME);
        // What is looked at is the person's, and is read as them: a link
        // there leads nowhere they can't go. What is said is the system's.
        let theirs = || Reach::of(ids.0, ids.1);
        let mut round = 0;
        loop {
            // Here again when the folder was taken away: a new one.
            let Some(watch) = find(|| {
                let _reach = theirs();
                watch(&folder).ok()
            }) else {
                eprintln!("saule-system: the desktop's folder can't be watched");
                return;
            };
            loop {
                round += 1;
                let items = {
                    let _reach = theirs();
                    items(&folder)
                };
                say(items, round);
                match changed(&watch) {
                    Change::Shown => {
                        std::thread::sleep(SETTLE);
                    }
                    Change::Gone => break,
                }
            }
        }
    });
}

/// The home `look` finds, waited for as long as it takes: from a USB drive
/// it is made when the Welcome screen is left, which may be much later.
fn home_of(look: impl Fn() -> Option<PathBuf>, pause: impl Fn(Duration)) -> PathBuf {
    loop {
        if let Some(home) = look() {
            return home;
        }
        pause(HOME);
    }
}

/// What `look` finds, asked again for a while where it finds nothing.
fn find<T>(look: impl Fn() -> Option<T>) -> Option<T> {
    for again in 0..TRIES {
        if let Some(found) = look() {
            return Some(found);
        }
        std::thread::sleep(Duration::from_secs(1 + u64::from(again / 3)));
    }
    None
}

/// The home of the person called `name`, under `root`: on the data disk
/// where that is there (init's `home_of`), else in memory. Not the one in
/// memory while the disk's is still to be made.
fn home_in(root: &Path, name: &str) -> Option<PathBuf> {
    let data = root.join("data");
    let home = if separate(root, &data) {
        data.join("home").join(name)
    } else {
        root.join("home").join(name)
    };
    home.is_dir().then_some(home)
}

/// Whether `folder` is a disk of its own.
fn separate(root: &Path, folder: &Path) -> bool {
    match (fs::metadata(root), fs::metadata(folder)) {
        (Ok(a), Ok(b)) => a.dev() != b.dev(),
        _ => false,
    }
}

/// The folder, made where there is none, and watched.
fn watch(folder: &Path) -> io::Result<fs::File> {
    if !folder.is_dir() {
        fs::create_dir(folder)?;
    }
    let path = CString::new(folder.as_os_str().as_encoded_bytes())?;
    let events = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF
        | libc::IN_ONLYDIR;
    // SAFETY: plain system calls; the path is NUL-terminated.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = fs::File::from_raw_fd(fd);
        if libc::inotify_add_watch(fd, path.as_ptr(), events) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }
}

#[derive(Debug, PartialEq)]
enum Change {
    /// Something shown there came, went or changed.
    Shown,
    /// The folder itself is no longer there.
    Gone,
}

/// Wait until the folder changes in a way that shows. A hidden file (a
/// download's or an editor's own) wakes nobody else.
fn changed(watch: &fs::File) -> Change {
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: reads into a buffer of that length.
        let read = unsafe { libc::read(watch.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if read <= 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Change::Gone;
        }
        if let Some(change) = said(&buffer[..read as usize]) {
            return change;
        }
    }
}

/// What the kernel's events, as read, come to; None for nothing that shows.
/// Each is four numbers (the watch, what happened, a cookie, the name's
/// length) and the name, filled up with zeros.
fn said(mut events: &[u8]) -> Option<Change> {
    const HEAD: usize = 16;
    let number = |at: &[u8]| u32::from_ne_bytes([at[0], at[1], at[2], at[3]]);
    let mut shown = None;
    while events.len() >= HEAD {
        let mask = number(&events[4..8]);
        let end = (HEAD + number(&events[12..16]) as usize).min(events.len());
        let name = &events[HEAD..end];
        if mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0 {
            return Some(Change::Gone);
        }
        // Too many at once to be told them all: anything may have changed.
        let lost = mask & libc::IN_Q_OVERFLOW != 0;
        if lost || name.first().is_some_and(|&first| first != b'.' && first != 0) {
            shown = Some(Change::Shown);
        }
        events = &events[end..];
    }
    shown
}

/// How many files and folders are shown there.
fn items(folder: &Path) -> usize {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
        .count()
}

fn say(items: usize, round: u64) {
    files::say("desktop", &[format!("items {items}"), format!("round {round}")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-desktop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn the_folder_is_made_where_there_is_none_and_hidden_files_are_not_counted() {
        let home = scratch("made");
        let folder = home.join(NAME);
        let _watch = watch(&folder).unwrap();
        assert!(folder.is_dir());
        assert_eq!(items(&folder), 0);
        fs::write(folder.join("Notes.txt"), "a").unwrap();
        fs::write(folder.join(".Notes.txt.part"), "a").unwrap();
        fs::create_dir(folder.join("Trip")).unwrap();
        assert_eq!(items(&folder), 2);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_file_that_shows_is_a_change_and_a_hidden_one_is_not() {
        let home = scratch("change");
        let folder = home.join(NAME);
        let seen = watch(&folder).unwrap();
        // The hidden one first: were it a change, this would answer
        // before the folder is taken away.
        fs::write(folder.join(".hidden"), "a").unwrap();
        fs::remove_file(folder.join(".hidden")).unwrap();
        fs::remove_dir(&folder).unwrap();
        assert_eq!(changed(&seen), Change::Gone);

        let seen = watch(&folder).unwrap();
        fs::write(folder.join("Notes.txt"), "a").unwrap();
        assert_eq!(changed(&seen), Change::Shown);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_home_made_long_after_the_start_is_still_found() {
        let waited = std::cell::Cell::new(Duration::ZERO);
        let look = || (waited.get() > Duration::from_secs(600)).then(|| PathBuf::from("/home/ada"));
        let home = home_of(look, |time| waited.set(waited.get() + time));
        assert_eq!(home, PathBuf::from("/home/ada"));
    }

    #[test]
    fn the_home_in_memory_is_the_one_without_a_data_disk() {
        let root = scratch("home");
        assert_eq!(home_in(&root, "ada"), None);
        // A folder called data on the same disk is no data disk.
        fs::create_dir_all(root.join("data/home/ada")).unwrap();
        fs::create_dir_all(root.join("home/ada")).unwrap();
        assert_eq!(home_in(&root, "ada"), Some(root.join("home/ada")));
        fs::remove_dir_all(root).unwrap();
    }
}

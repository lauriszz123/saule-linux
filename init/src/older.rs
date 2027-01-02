//! The passwords' file as versions of the system before this one know it:
//! in the person's home, where every app could read it.
//!
//! They are kept elsewhere now (`bridge_line.rs`), but the older version may
//! start again (the stick's Repair takes an update back, `update.rs`), and
//! nothing of this one runs then to give them back. So its file stays where
//! it was and is kept up with each password that is saved, and while this
//! version runs an empty file is mounted over it, before any app starts: what
//! is under it only root can take away. The older version mounts nothing, and
//! finds its file.
//!
//! What the older version saves it writes to a new file, put in the old
//! one's place. Ours has a mark that only root can make ([`MARK`]), so a
//! file without one is the older version's: what is in it is put by in
//! [`BEFORE`] for the bridge, which adds what it has not got
//! (`../../wayland/src/secrets.rs`), and the file is made anew with a mark.
//! The first start after the update is the same.

use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::account::Reach;
use crate::bridge_line::{keep_as, KEPT, MOST, PASSWORDS, PRIVATE};
use crate::{log, storage};

/// In the home.
const FILE: &str = ".local/share/keyrings/saule.keys";
/// Beside the passwords: what an older version left, until it is taken in.
const BEFORE: &str = "passwords.before";
/// Programs without root's rights neither see nor make a mark of this kind.
const MARK: &CStr = c"trusted.saule.copy";
/// The line that says the older versions' file was looked for already
/// (`MOVED` in `secrets.rs`).
const MOVED: &[u8] = b"#2\n";

enum Copy {
    /// No older version has a file here (the stick, no data disk).
    None,
    /// It could not be read or put by: nothing may be kept without it.
    Failed,
    Held { file: File, at: PathBuf },
}

static COPY: Mutex<Copy> = Mutex::new(Copy::None);

fn held() -> std::sync::MutexGuard<'static, Copy> {
    COPY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Before anything of the person's is started.
pub fn cover(home: &Path, uid: libc::uid_t, gid: libc::gid_t) {
    if !storage::mounted() || !home.starts_with(storage::MOUNT) {
        return;
    }
    let at = home.join(FILE);
    let made = fs::DirBuilder::new().recursive(true).mode(0o700).create(KEPT);
    let there = match made.and_then(|()| put_by(&at, Path::new(KEPT), MARK, uid, gid)) {
        Ok(there) => there,
        Err(error) => {
            log::warn(&format!("the passwords kept before could not be read: {error}"));
            *held() = Copy::Failed;
            return;
        }
    };
    let made = make(&at, there, Path::new(KEPT), MARK, uid, gid).and_then(|file| mount_over(&file).map(|()| file));
    match made {
        Ok(file) => *held() = Copy::Held { file, at },
        Err(error) => {
            // All there is is kept; here every app could read it.
            log::warn(&format!("an older version of the system would have no passwords: {error}"));
            let _reach = Reach::of(uid, gid);
            let _ = fs::remove_file(&at);
        }
    }
}

fn mount_over(file: &File) -> io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(PRIVATE)?;
    let empty = Path::new(PRIVATE).join("empty");
    // Anyone's to read: a copy of the home goes through without an error.
    drop(OpenOptions::new().write(true).create(true).truncate(true).mode(0o444).open(&empty)?);
    let (from, to) = (CString::new(empty.as_os_str().as_encoded_bytes())?, CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?);
    // SAFETY: two names that live across the call.
    match unsafe { libc::mount(from.as_ptr(), to.as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Let go of it, for the disk to be.
pub fn uncover() {
    let Copy::Held { file, at } = std::mem::replace(&mut *held(), Copy::None) else {
        return;
    };
    drop(file);
    if let Ok(at) = CString::new(at.as_os_str().as_encoded_bytes()) {
        // SAFETY: a name that lives across the call.
        unsafe { libc::umount2(at.as_ptr(), libc::MNT_DETACH) };
    }
}

/// What an older version left and is not taken in yet.
pub fn before(kept: &Path) -> io::Result<Vec<u8>> {
    if matches!(*held(), Copy::Failed) {
        return Err(io::Error::other("the file kept before could not be read"));
    }
    read(&kept.join(BEFORE)).map(Option::unwrap_or_default)
}

/// It is among those kept now, on the disk.
pub fn taken(kept: &Path) -> io::Result<()> {
    match fs::remove_file(kept.join(BEFORE)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `text` was kept: an older version is to have it too.
pub fn follow(text: &[u8]) {
    if let Copy::Held { file, .. } = &mut *held() {
        if let Err(error) = write_over(file, &as_before(text)) {
            log::warn(&format!("an older version of the system would not have the last password: {error}"));
        }
    }
}

/// The passwords as an older version writes them: of no app.
fn as_before(text: &[u8]) -> Vec<u8> {
    let lines = text.split_inclusive(|byte| *byte == b'\n').filter(|line| *line != MOVED);
    lines
        .flat_map(|line| match line.first() {
            Some(b'@') => line.iter().position(|byte| *byte == b'\t').map_or(line, |tab| &line[tab + 1..]),
            _ => line,
        })
        .copied()
        .collect()
}

/// What the older version saved at `at`, put by in `kept`; and the file there
/// if it is ours, with what is in it.
fn put_by(at: &Path, kept: &Path, mark: &CStr, uid: libc::uid_t, gid: libc::gid_t) -> io::Result<Option<(File, Vec<u8>)>> {
    // As the person: a link there leads nowhere the person could not go.
    let there = {
        let _reach = Reach::of(uid, gid);
        OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(at)
    };
    let mut file = match there {
        Ok(file) => file,
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ENOTDIR)) => return Ok(None),
        Err(error) => return Err(error),
    };
    let about = file.metadata()?;
    if !about.is_file() || about.len() > MOST {
        return Err(io::Error::other("no file of passwords"));
    }
    let mut text = Vec::new();
    file.read_to_end(&mut text)?;
    if marked(&file, mark) {
        // With a second name an app would reach it by that.
        let alone = about.nlink() == 1 && fs::symlink_metadata(at)?.is_file();
        return Ok(alone.then_some((file, text)));
    }
    if !text.is_empty() {
        keep_as(&kept.join(BEFORE), &text)?;
    }
    Ok(None)
}

/// The file an older version is to find at `at`: the one `there` is, or a
/// new one, with all that is kept.
fn make(at: &Path, there: Option<(File, Vec<u8>)>, kept: &Path, mark: &CStr, uid: libc::uid_t, gid: libc::gid_t) -> io::Result<File> {
    let now = match read(&kept.join(BEFORE))? {
        Some(before) => before,
        None => match read(&kept.join(PASSWORDS))? {
            Some(passwords) => as_before(&passwords),
            None => {
                // Looked for, and there were none.
                keep_as(&kept.join(PASSWORDS), MOVED)?;
                Vec::new()
            }
        },
    };
    if let Some((mut file, text)) = there {
        if text != now {
            write_over(&mut file, &now)?;
        }
        return Ok(file);
    }
    let (part, folder) = (at.with_extension("new"), at.parent().unwrap_or(Path::new("/")));
    let mut file = {
        let _reach = Reach::of(uid, gid);
        fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        let _ = fs::remove_file(&part);
        OpenOptions::new().read(true).write(true).create_new(true).mode(0o600).open(&part)?
    };
    write_over(&mut file, &now)?;
    // SAFETY: an open descriptor, a name and a byte that live across the call.
    if unsafe { libc::fsetxattr(file.as_raw_fd(), mark.as_ptr(), b"1".as_ptr().cast(), 1, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _reach = Reach::of(uid, gid);
    fs::rename(&part, at)?;
    File::open(folder)?.sync_all()?;
    Ok(file)
}

fn marked(file: &File, mark: &CStr) -> bool {
    // SAFETY: as above; no room is given, and only the length asked for.
    unsafe { libc::fgetxattr(file.as_raw_fd(), mark.as_ptr(), std::ptr::null_mut(), 0) > 0 }
}

fn write_over(file: &mut File, text: &[u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(text)?;
    file.set_len(text.len() as u64)?;
    file.sync_all()
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One that no right is needed for.
    const TESTED: &CStr = c"user.saule.copy";

    struct Computer {
        folder: PathBuf,
        at: PathBuf,
    }

    impl Computer {
        fn new(name: &str) -> Computer {
            let folder = std::env::temp_dir().join(format!("saule-older-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(folder.join("kept")).unwrap();
            Computer { at: folder.join("home").join(FILE), folder }
        }

        fn starts(&self) -> File {
            self.starts_with(&self.folder.join("kept")).unwrap()
        }

        fn starts_with(&self, kept: &Path) -> io::Result<File> {
            // SAFETY: plain system calls.
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            let there = put_by(&self.at, kept, TESTED, uid, gid)?;
            make(&self.at, there, kept, TESTED, uid, gid)
        }

        fn kept(&self, name: &str) -> String {
            fs::read_to_string(self.folder.join("kept").join(name)).unwrap_or_default()
        }

        fn copy(&self) -> String {
            fs::read_to_string(&self.at).unwrap()
        }

        /// As the older version does, in a new file each time.
        fn older_writes(&self, text: &str) {
            fs::create_dir_all(self.at.parent().unwrap()).unwrap();
            let part = self.at.with_extension("new");
            fs::write(&part, text).unwrap();
            fs::rename(&part, &self.at).unwrap();
        }
    }

    impl Drop for Computer {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    #[test]
    fn to_the_older_version_and_back_nothing_is_lost() {
        let computer = Computer::new("back");
        let kept = computer.folder.join("kept");
        computer.older_writes("1\ta\n");
        // The update, started twice before anything asked for a password.
        drop(computer.starts());
        let mut file = computer.starts();
        assert_eq!(computer.kept(BEFORE), "1\ta\n");
        assert_eq!(computer.kept(PASSWORDS), "", "not looked at yet");
        // The bridge has it among its own, and keeps another.
        let now = b"#2\n@linux.slack\t1\ta\n@? linux.b\t2\tb\nodd\n";
        keep_as(&kept.join(PASSWORDS), now).unwrap();
        taken(&kept).unwrap();
        write_over(&mut file, &as_before(now)).unwrap();
        // The older version has both, and adds its own.
        assert_eq!(computer.copy(), "1\ta\n2\tb\nodd\n");
        computer.older_writes("1\ta\n2\tb\n3\tc\n");
        drop(computer.starts());
        assert_eq!(computer.kept(BEFORE), "1\ta\n2\tb\n3\tc\n");
        assert_eq!(computer.copy(), "1\ta\n2\tb\n3\tc\n", "should it start once more");
        assert_eq!(computer.kept(PASSWORDS).as_bytes(), now);
        taken(&kept).unwrap();
        drop(computer.starts());
        assert_eq!(computer.kept(BEFORE), "", "its own file is not taken for the older one's");
    }

    #[test]
    fn a_copy_cut_short_is_made_whole() {
        let computer = Computer::new("short");
        keep_as(&computer.folder.join("kept").join(PASSWORDS), b"#2\n@linux.a\t1\tword\n").unwrap();
        drop(computer.starts());
        assert_eq!(computer.copy(), "1\tword\n");
        OpenOptions::new().write(true).open(&computer.at).unwrap().set_len(3).unwrap();
        drop(computer.starts());
        assert_eq!((computer.copy().as_str(), computer.kept(BEFORE).as_str()), ("1\tword\n", ""));
    }

    #[test]
    fn a_second_name_for_the_file_leads_to_it_no_more() {
        let computer = Computer::new("linked");
        drop(computer.starts());
        assert_eq!(computer.kept(PASSWORDS), "#2\n", "there were none");
        let other = computer.folder.join("other");
        fs::hard_link(&computer.at, &other).unwrap();
        let mut file = computer.starts();
        write_over(&mut file, b"word").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "");
        assert_eq!(computer.copy(), "word");
        // A link in its place is replaced, and what it leads to is left.
        fs::remove_file(&computer.at).unwrap();
        std::os::unix::fs::symlink(&other, &computer.at).unwrap();
        let mut file = computer.starts();
        write_over(&mut file, b"word").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "");
    }

    #[test]
    fn what_cannot_be_read_is_left_as_it_is() {
        let computer = Computer::new("failed");
        computer.older_writes("1\ta\n");
        assert!(computer.starts_with(&computer.folder.join("nowhere")).is_err());
        assert_eq!(computer.copy(), "1\ta\n");
        fs::remove_file(&computer.at).unwrap();
        fs::create_dir(&computer.at).unwrap();
        assert!(computer.starts_with(&computer.folder.join("kept")).is_err());
    }
}

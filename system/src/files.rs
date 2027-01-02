//! The folder this is spoken to through, and writing how things stand.

use std::ffi::CString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const FOLDER: &str = "/run/saule/system";

pub fn requests() -> PathBuf {
    Path::new(FOLDER).join("requests")
}

/// Make the folder: readable by all, and its `requests` the session
/// account's alone (`owner`: its user and group ids).
pub fn prepare(owner: Option<(u32, u32)>) -> io::Result<()> {
    fs::create_dir_all(FOLDER)?;
    fs::set_permissions(FOLDER, fs::Permissions::from_mode(0o755))?;
    if let Some(parent) = Path::new(FOLDER).parent() {
        fs::set_permissions(parent, fs::Permissions::from_mode(0o755))?;
    }

    let requests = requests();
    fs::create_dir_all(&requests)?;
    fs::set_permissions(&requests, fs::Permissions::from_mode(0o700))?;
    if let Some((uid, gid)) = owner {
        let path = CString::new(requests.as_os_str().as_encoded_bytes())?;
        // SAFETY: a NUL-terminated path that outlives the call.
        if unsafe { libc::chown(path.as_ptr(), uid, gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The bytes of a small file somebody else may have put at `path`: a plain
/// file of at most `most` bytes. Not a link, which would have root read
/// for them what they can't; nor a pipe or a device, which would keep it
/// waiting or never end.
pub fn read_small(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    plain(path)?.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The same of a file that may be long: its last `most` bytes.
pub fn read_end(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = plain(path)?;
    let long = file.metadata()?.len();
    file.seek(SeekFrom::Start(long.saturating_sub(most)))?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn plain(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a plain file"));
    }
    Ok(file)
}

/// This thread's reach in the file system, made the account's own until
/// this is dropped: root reading in a folder whose owner could turn any
/// part of it into a link (init's `account.rs` has the same).
pub struct Reach(());

impl Reach {
    pub fn of(uid: u32, gid: u32) -> Reach {
        // SAFETY: plain system calls. The group first, while root still.
        unsafe {
            libc::setfsgid(gid);
            libc::setfsuid(uid);
        }
        Reach(())
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        // SAFETY: plain system calls.
        unsafe {
            libc::setfsuid(libc::geteuid());
            libc::setfsgid(libc::getegid());
        }
    }
}

/// Say how the thing called `name` stands: `lines`, each a name and its
/// value. Written beside and renamed over, so a reader never sees half.
pub fn say(name: &str, lines: &[String]) {
    say_in(Path::new(FOLDER), name, lines);
}

/// As [`say`], read by the session alone: what is no app's to know.
pub fn say_to_session(name: &str, lines: &[String]) {
    let folder = Path::new(FOLDER);
    let account = fs::metadata(folder.join("requests")).map(|about| about.gid());
    write(folder, name, lines, 0o640, account.ok());
}

pub fn say_in(folder: &Path, name: &str, lines: &[String]) {
    write(folder, name, lines, 0o644, None);
}

fn write(folder: &Path, name: &str, lines: &[String], mode: u32, group: Option<u32>) {
    let path = folder.join(name);
    let part = folder.join(format!(".{name}.part"));
    let mut text = lines.join("\n");
    text.push('\n');

    // Unchanged: left alone, so a reader watching the file's time sees
    // changes and nothing else.
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return;
    }
    // Closed before anything is in it, not after.
    let _ = fs::remove_file(&part);
    let made = fs::OpenOptions::new().write(true).create_new(true).mode(mode & 0o600).open(&part);
    if made.is_ok_and(|mut file| file.write_all(text.as_bytes()).is_ok()) {
        if let Some(group) = group {
            let _ = std::os::unix::fs::chown(&part, None, Some(group));
        }
        let _ = fs::set_permissions(&part, fs::Permissions::from_mode(mode));
        let _ = fs::rename(&part, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_somebody_else_put_there_is_read_only_as_a_small_plain_file() {
        let folder = std::env::temp_dir().join(format!("saule-read-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("key"), "secret").unwrap();
        assert_eq!(read_small(&folder.join("key"), 100).unwrap(), b"secret");
        assert_eq!(read_small(&folder.join("key"), 3).unwrap(), b"sec");
        assert_eq!(read_end(&folder.join("key"), 3).unwrap(), b"ret");
        assert_eq!(read_end(&folder.join("key"), 100).unwrap(), b"secret");
        std::os::unix::fs::symlink(folder.join("key"), folder.join("link")).unwrap();
        assert!(read_small(&folder.join("link"), 100).is_err());
        assert!(read_small(Path::new("/dev/zero"), 100).is_err());
        let pipe = CString::new(folder.join("pipe").to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(read_small(&folder.join("pipe"), 100).is_err());
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn what_is_said_is_the_file_s_lines() {
        let folder = std::env::temp_dir().join(format!("saule-system-say-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();

        say_in(&folder, "sound", &["volume 60".into(), "muted 0".into()]);
        assert_eq!(
            fs::read_to_string(folder.join("sound")).unwrap(),
            "volume 60\nmuted 0\n"
        );

        say_in(&folder, "sound", &["volume 20".into()]);
        assert_eq!(
            fs::read_to_string(folder.join("sound")).unwrap(),
            "volume 20\n"
        );
        // Nothing half-written is left beside it.
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        fs::remove_dir_all(folder).unwrap();
    }
}

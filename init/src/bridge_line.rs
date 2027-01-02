//! What the bridge asks init for besides its apps' groups, over the same
//! line (`apart.rs`): two things that the person's account may use and that
//! no app, which runs as the same account, is to reach.
//!
//!   "sound server"   the socket PulseAudio is to listen on, and a way to
//!                    it: no path leads there, so every app comes by the
//!                    bridge (`../../wayland/src/sound_gate.rs`)
//!   "passwords"      those kept for apps (`../../wayland/src/secrets.rs`),
//!                    as they were kept last
//!   "keep"           and as they are now, in a file that comes with it
//!   "older"          those an older version of the system left, if any are
//!                    not among them yet (`older.rs`)
//!   "taken"          they are now
//!
//! Each is answered with `1` and the descriptors, or `0`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use crate::older;

/// Root's alone: nobody else can look for anything in it.
pub const PRIVATE: &str = "/run/saule/private";
/// Where the passwords are kept; in memory (`PRIVATE`) with no data disk.
pub const KEPT: &str = "/data/account";
pub const PASSWORDS: &str = "passwords";
/// No person's passwords are more than this.
pub const MOST: u64 = 16 << 20;

/// Whether `said` is one of these, and no program's group.
pub fn is(said: &str) -> bool {
    ["sound server", "passwords", "keep", "older", "taken"].contains(&said)
}

/// What is asked for.
pub fn answer(said: &str, with: Option<OwnedFd>) -> io::Result<Vec<OwnedFd>> {
    let folder = if Path::new(KEPT).is_dir() { PathBuf::from(KEPT) } else { private()? };
    match (said, with) {
        ("sound server", _) => sound(&private()?),
        ("passwords", _) => read(&folder.join(PASSWORDS)),
        ("older", _) => given(&older::before(&folder)?),
        ("taken", _) => older::taken(&folder).map(|()| Vec::new()),
        ("keep", Some(text)) => keep(&folder.join(PASSWORDS), text.into()).map(|()| Vec::new()),
        _ => Err(io::Error::other("nothing to keep")),
    }
}

fn private() -> io::Result<PathBuf> {
    let folder = PathBuf::from(PRIVATE);
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
    Ok(folder)
}

/// A socket listened on in `folder`, and the socket's own place, by which
/// whoever has it connects (`/proc/self/fd/N`).
fn sound(folder: &Path) -> io::Result<Vec<OwnedFd>> {
    let path = folder.join("sound");
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666))?;
    // Not by `OpenOptions`, which takes `O_PATH` for a way to read here.
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    // SAFETY: a name that lives across the call; the descriptor is new.
    let place = unsafe {
        let fd = libc::open(name.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd)
    };
    Ok(vec![listener.into(), place])
}

/// The passwords, in a file of their own that is nowhere on the disk: the
/// one there is not the bridge's to have open.
fn read(path: &Path) -> io::Result<Vec<OwnedFd>> {
    let mut text = Vec::new();
    match File::open(path) {
        Ok(file) => file.take(MOST).read_to_end(&mut text)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error),
    };
    given(&text)
}

fn given(text: &[u8]) -> io::Result<Vec<OwnedFd>> {
    // SAFETY: a name that lives across the call; the descriptor is new.
    let mut file = unsafe {
        let fd = libc::memfd_create(c"passwords".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        <File as std::os::fd::FromRawFd>::from_raw_fd(fd)
    };
    file.write_all(text)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(vec![file.into()])
}

fn keep(path: &Path, mut from: File) -> io::Result<()> {
    from.seek(SeekFrom::Start(0))?;
    let mut text = Vec::new();
    from.take(MOST + 1).read_to_end(&mut text)?;
    if text.len() as u64 > MOST {
        return Err(io::Error::other("too much to keep"));
    }
    keep_as(path, &text)?;
    older::follow(&text);
    Ok(())
}

/// Written beside and renamed over, and on the disk before that.
pub fn keep_as(path: &Path, text: &[u8]) -> io::Result<()> {
    let part = path.with_extension("part");
    let _ = fs::remove_file(&part);
    let mut out = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
    out.write_all(text)?;
    out.sync_all()?;
    fs::rename(&part, path)?;
    // The new name too, before what it was made from may go.
    path.parent().map_or(Ok(()), |folder| File::open(folder)?.sync_all())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-line-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn the_sound_server_s_socket_is_reached_by_who_was_given_it() {
        let folder = folder("sound");
        let given = sound(&folder).unwrap();
        let listener = UnixListener::from(given[0].try_clone().unwrap());
        // Even with its name gone.
        fs::remove_file(folder.join("sound")).unwrap();
        let mut client = UnixStream::connect(format!("/proc/self/fd/{}", given[1].as_raw_fd())).unwrap();
        client.write_all(b"x").unwrap();
        let mut one = [0];
        listener.accept().unwrap().0.read_exact(&mut one).unwrap();
        assert_eq!(&one, b"x");
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn passwords_are_kept_whole_and_root_s_alone() {
        let folder = folder("keep");
        let path = folder.join(PASSWORDS);
        let given = |path: &Path| {
            let mut text = String::new();
            File::from(read(path).unwrap().remove(0)).read_to_string(&mut text).unwrap();
            text
        };
        assert_eq!(given(&path), "", "none yet");
        for text in ["one\n", "two\nthree\n", ""] {
            let from = folder.join("from");
            fs::write(&from, text).unwrap();
            keep(&path, File::open(&from).unwrap()).unwrap();
            assert_eq!(given(&path), text);
            assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn what_is_asked_for_is_no_group_s_name() {
        for said in ["sound server", "passwords", "keep", "older", "taken"] {
            assert!(is(said));
        }
        for said in ["linux.passwords", "part.sound", "", "linux.keep"] {
            assert!(!is(said));
        }
        assert!(answer("keep", None).is_err());
    }
}

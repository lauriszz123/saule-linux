//! A group for each app, by which the system tells apps apart.
//!
//! Every app runs as the person's account, so the account says nothing of
//! which one is asking; and what an app says of itself (its window's name,
//! its environment, its program's path) is the app's to choose. So each is
//! started in a control group of its own, `/sys/fs/cgroup/app/ID-N`. The
//! groups are root's: a process cannot leave its own, what it starts is in
//! it too, and `/proc/PID/cgroup` says which it is to whoever asks. The
//! window manager's service, the bridge and saule-system go by it.
//!
//! The ids, by their first word:
//!
//!   saule.NAME   one of the system's own apps, `/bin/apps/NAME`
//!   linux.ENTRY  a Linux app, by its desktop entry in a folder of the
//!                system's (installed by a package, the App Store)
//!   home.ENTRY   one whose entry is in the person's home, where any app
//!                can write: what such a name says is no more than that
//!   part.NAME    no app: the bridge and Xwayland (`part.bridge`), the
//!                session bus and what it starts (`part.bus`), the sound
//!                server (`part.sound`), the search agent (`part.search`)
//!
//! `N` counts up, so no two groups of one start of the computer are
//! called the same. A process in no such group is no app's (init's own, the
//! services, the window manager's).
//!
//! The system's own apps are put in their groups as they are started
//! (`launcher.rs`). A Linux app is started by the bridge, which is the
//! person's account and cannot: it has a line to init ([`line_for`]), and
//! each of its children says on it what it is before its program runs, and
//! waits until it is there. The kernel says which process is asking, and
//! the line is the bridge's alone.
//!
//! A group costs a folder in memory; the empty ones are cleared away as the
//! next is made.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{bridge_line, log};

/// Where the apps' groups are.
pub const ROOT: &str = "/sys/fs/cgroup/app";

/// The apps that change the computer, which the window manager does it for
/// (saule-wm's `Callers.sau`; Disk Utility only erases drives): nothing
/// another app can write is loaded into them.
pub const MANAGERS: [&str; 4] = ["saule.settings", "saule.app-store", "saule.files", "saule.disk-utility"];

/// What the bridge is told its line to init in: a descriptor's number.
pub const LINE: &str = "SAULE_APART";

/// The longest id. A desktop entry's name may be longer; its end is cut.
const LONGEST: usize = 160;

/// How many groups were made since the computer started. Held while one
/// is made and joined, so that no other thread clears it away meanwhile.
static MADE: Mutex<u64> = Mutex::new(0);

/// A group just made, which nobody is in yet: kept until they are.
pub struct Group {
    folder: PathBuf,
    /// Its `cgroup.procs`, for `groups::join` in a child before `exec`.
    pub procs: CString,
    _held: MutexGuard<'static, u64>,
}

/// The folder the groups are made in, once `/sys/fs/cgroup` is mounted.
pub fn start() {
    if let Err(error) = fs::create_dir_all(ROOT) {
        log::warn(&format!("apps are not told apart: {ROOT}: {error}"));
    }
}

/// `name` as the last part of an id: letters, digits, `.`, `_` and `-`,
/// anything else an underscore.
pub fn plain(name: &str) -> String {
    name.chars()
        .take(LONGEST)
        .map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' })
        .collect()
}

/// A new group for the app `id`.
pub fn group(id: &str) -> Option<Group> {
    match group_in(Path::new(ROOT), id) {
        Ok(group) => Some(group),
        Err(error) => {
            log::warn(&format!("no group for {id}: {error}"));
            None
        }
    }
}

fn group_in(root: &Path, id: &str) -> io::Result<Group> {
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    // Those nobody is in any more: the kernel removes no other.
    for entry in fs::read_dir(root)?.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_dir(entry.path());
        }
    }
    *made += 1;
    let folder = root.join(format!("{id}-{made}"));
    fs::create_dir(&folder)?;
    let procs = CString::new(folder.join("cgroup.procs").as_os_str().as_encoded_bytes())?;
    Ok(Group { folder, procs, _held: made })
}

/// A line for the bridge about to start, and a thread that answers it for
/// as long as the bridge has its end: that end.
pub fn line_for() -> io::Result<OwnedFd> {
    let (ours, its) = pair()?;
    std::thread::Builder::new()
        .name("apart".into())
        // It only makes folders: no need of the usual two megabytes.
        .stack_size(128 * 1024)
        .spawn(move || {
            while let Some((pid, said, with)) = heard(&ours) {
                if bridge_line::is(&said) {
                    let given = bridge_line::answer(&said, with);
                    if let Err(error) = &given {
                        log::warn(&format!("Linux apps: no {said}: {error}"));
                    }
                    give(&ours, given.ok());
                    continue;
                }
                let done = place(Path::new(ROOT), pid, &said);
                if let Err(error) = &done {
                    log::warn(&format!("Linux apps: process {pid} has no group: {error}"));
                }
                give(&ours, done.ok().map(|()| Vec::new()));
            }
        })?;
    Ok(its)
}

/// Answer with `1` and `files`, or `0` where there is nothing to give.
fn give(ours: &OwnedFd, files: Option<Vec<OwnedFd>>) {
    let word: &[u8] = if files.is_some() { b"1" } else { b"0" };
    let files: Vec<libc::c_int> = files.iter().flatten().map(|file| file.as_raw_fd()).collect();
    let size = std::mem::size_of_val(&files[..]);
    let mut part = libc::iovec { iov_base: word.as_ptr() as *mut _, iov_len: 1 };
    let mut control = [0u64; 8];
    // SAFETY: a header all zeroes is a valid one; what it points to lives
    // across the call, and `control` has room for a header and two
    // descriptors, which is the most there are.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        if !files.is_empty() && size <= 2 * std::mem::size_of::<libc::c_int>() {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(size as u32) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(size as u32) as _;
            std::ptr::copy_nonoverlapping(files.as_ptr().cast::<u8>(), libc::CMSG_DATA(header), size);
        }
        libc::sendmsg(ours.as_raw_fd(), &message, libc::MSG_NOSIGNAL);
    }
}

/// Process `pid`, which said it is to be `id`, in a group of that name.
fn place(root: &Path, pid: libc::pid_t, id: &str) -> io::Result<()> {
    if !may_be(id) {
        return Err(io::Error::other("it asked for no Linux app's name"));
    }
    let group = group_in(root, id)?;
    fs::write(group.folder.join("cgroup.procs"), pid.to_string())
}

/// Whether the bridge may have one of its children called `id`: a Linux
/// app or a part of its own, never one of the system's apps.
fn may_be(id: &str) -> bool {
    let name = ["linux.", "home.", "part."].iter().find_map(|kind| id.strip_prefix(kind));
    name.is_some_and(|name| !name.is_empty() && name == plain(name) && name != "bridge" && name != "search")
}

/// Two ends of a line, whole messages on it: init's says who sent each.
fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    let yes: libc::c_int = 1;
    // SAFETY: an array of two to be filled, and an option of an int's size.
    unsafe {
        if libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, ends.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        let (ours, its) = (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]));
        let size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        if libc::setsockopt(ours.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PASSCRED, (&yes as *const libc::c_int).cast(), size) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((ours, its))
    }
}

/// The next message, the process that sent it, as the kernel says, and a
/// file with it: `None` once the other end is closed.
fn heard(ours: &OwnedFd) -> Option<(libc::pid_t, String, Option<OwnedFd>)> {
    let mut text = [0u8; 256];
    // Room for one `ucred`, as aligned as a header must be.
    let mut control = [0u64; 8];
    loop {
        let mut part = libc::iovec { iov_base: text.as_mut_ptr().cast(), iov_len: text.len() };
        // SAFETY: a header all zeroes is a valid one, and what it points to
        // lives across the call.
        let (read, sender) = unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut part;
            message.msg_iovlen = 1;
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = std::mem::size_of_val(&control) as _;
            let read = libc::recvmsg(ours.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC);
            (read, if read > 0 { sent_by(&message) } else { (None, None) })
        };
        match read {
            0 => return None,
            ..0 => {
                if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    return None;
                }
            }
            _ => {
                let said = String::from_utf8_lossy(&text[..read as usize]).into_owned();
                return Some((sender.0.unwrap_or(0), said, sender.1));
            }
        }
    }
}

/// Who sent `message`, and the file it came with.
///
/// # Safety
/// `message` was filled by `recvmsg`, its control buffer still there.
unsafe fn sent_by(message: &libc::msghdr) -> (Option<libc::pid_t>, Option<OwnedFd>) {
    let (mut by, mut file) = (None, None);
    let mut header = libc::CMSG_FIRSTHDR(message);
    while !header.is_null() {
        if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_CREDENTIALS {
            let sender: libc::ucred = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast());
            by = Some(sender.pid);
        }
        if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
            let files = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / std::mem::size_of::<libc::c_int>();
            for at in 0..files {
                // Each is this process's from here on; all but one are closed.
                let fd: libc::c_int = std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<libc::c_int>().add(at));
                file = Some(OwnedFd::from_raw_fd(fd));
            }
        }
        header = libc::CMSG_NXTHDR(message, header);
    }
    (by, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-apart-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn each_start_of_an_app_has_a_group_of_its_own() {
        let root = folder("groups");
        let first = group_in(&root, "saule.terminal").unwrap();
        let name = first.folder.file_name().unwrap().to_str().unwrap().to_string();
        assert!(name.starts_with("saule.terminal-"), "{name}");
        assert_eq!(first.procs.to_str().unwrap(), first.folder.join("cgroup.procs").to_str().unwrap());
        // Somebody in it: a folder that is not empty is not cleared away.
        fs::write(first.folder.join("cgroup.procs"), "1").unwrap();
        let kept = first.folder.clone();
        drop(first);
        let second = group_in(&root, "saule.terminal").unwrap();
        assert!(kept.is_dir() && second.folder != kept);
        // Left empty, it goes as the next is made.
        let empty = second.folder.clone();
        drop(second);
        let _third = group_in(&root, "saule.files").unwrap();
        assert!(!empty.exists() && kept.is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_bridge_names_linux_apps_and_its_own_parts_alone() {
        for id in ["linux.org.gnome.Epiphany", "home.wine-Programs-Notepad__", "part.bus"] {
            assert!(may_be(id), "{id}");
        }
        for id in [
            "saule.settings", "linux.", "linux", "", "part.bridge", "part.search",
            "linux.a/b", "linux.a b", "linux...\n", "app/linux.x", "LINUX.x",
        ] {
            assert!(!may_be(id), "{id}");
        }
        assert!(!may_be(&format!("linux.{}", "x".repeat(LONGEST + 1))));
    }

    #[test]
    fn a_name_is_made_one_a_folder_can_have() {
        assert_eq!(plain("org.gnome.Epiphany"), "org.gnome.Epiphany");
        assert_eq!(plain("Foo Bar/é\n"), "Foo_Bar___");
        assert_eq!(plain(&"x".repeat(500)).len(), LONGEST);
    }

    #[test]
    fn who_asks_is_the_kernel_s_to_say() {
        let (ours, its) = pair().unwrap();
        let fd = its.as_raw_fd();
        // A child that says its name, as the bridge's do, and another's pid.
        let mut child = {
            use std::os::unix::process::CommandExt;
            let mut command = std::process::Command::new("/bin/true");
            // SAFETY: only a system call, on what was made before the fork.
            unsafe {
                command.pre_exec(move || {
                    libc::send(fd, b"linux.one".as_ptr().cast(), 9, 0);
                    Ok(())
                });
            }
            command.spawn().unwrap()
        };
        let (pid, said, with) = heard(&ours).unwrap();
        assert_eq!((pid, said.as_str(), with.is_some()), (child.id() as libc::pid_t, "linux.one", false));
        child.wait().unwrap();
        drop(its);
        assert!(heard(&ours).is_none(), "the bridge has gone");
    }

    #[test]
    fn a_process_is_put_in_the_group_it_asked_for() {
        let root = folder("place");
        place(&root, 42, "linux.slack").unwrap();
        let groups: Vec<PathBuf> = fs::read_dir(&root).unwrap().flatten().map(|entry| entry.path()).collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(fs::read_to_string(groups[0].join("cgroup.procs")).unwrap(), "42");
        assert!(place(&root, 42, "saule.settings").is_err());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&root);
    }
}

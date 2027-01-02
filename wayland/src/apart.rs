//! Which app a process is of, by the control group it is in.
//!
//! Init starts each of the system's apps in a group of its own, and gives
//! the bridge a line to have the Linux apps it starts put in theirs
//! (`../../init/src/apart.rs`, which says what the groups are called). An
//! app cannot leave its group nor choose its name, so the group is who it
//! is, where its windows' names and its environment are what it says.
//!
//! Without the line (the bridge run on another desktop) programs start as
//! they are, and no process is known.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::{Mutex, PoisonError};

/// What init says its line in: a descriptor's number.
const LINE: &str = "SAULE_APART";
/// The longest name init takes.
const LONGEST: usize = 160;
/// How long init is waited for.
const ANSWERS: libc::timeval = libc::timeval { tv_sec: 5, tv_usec: 0 };

/// The line to init. Held while a program is started, so that its answer
/// is that program's.
static INIT: Mutex<Option<OwnedFd>> = Mutex::new(None);

/// A part of the bridge started as a program of its own, which is no app.
pub fn part(name: &str) -> String {
    format!("part.{name}")
}

/// The app whose entry is `id`, in a folder of the system's or, `home`, of
/// the person's.
pub fn app(id: &str, home: bool) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' };
    let name: String = id.chars().take(LONGEST).map(plain).collect();
    format!("{}.{name}", if home { "home" } else { "linux" })
}

/// Take the line init gave, before anything is started: no program of ours
/// is to have it.
pub fn take() {
    let Some(fd) = std::env::var(LINE).ok().and_then(|text| text.parse::<i32>().ok()) else {
        return;
    };
    // SAFETY: before any thread is started. The descriptor is this
    // program's since it began, and nothing else's here; one that is none
    // fails the first call.
    unsafe {
        std::env::remove_var(LINE);
        if fd < 3 || libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0 {
            return;
        }
        let size = std::mem::size_of::<libc::timeval>() as libc::socklen_t;
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&ANSWERS as *const libc::timeval).cast(), size);
        *INIT.lock().unwrap_or_else(PoisonError::into_inner) = Some(OwnedFd::from_raw_fd(fd));
        // What this program holds (the passwords, the way to the sound
        // server) is not to be had through /proc by the apps, which run as
        // the same account.
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
}

/// Start `command` in a group of its own called `id`. It does not run
/// where init would not have it there.
pub fn start(command: &mut Command, id: &str) -> io::Result<Child> {
    let init = INIT.lock().unwrap_or_else(PoisonError::into_inner);
    start_on(init.as_ref(), command, id)
}

fn start_on(init: Option<&OwnedFd>, command: &mut Command, id: &str) -> io::Result<Child> {
    if let Some(fd) = init.map(|line| line.as_raw_fd()) {
        let id = id.to_string();
        // SAFETY: only system calls, on what was made before the fork; the
        // descriptor is open for as long as `init` is.
        unsafe {
            command.pre_exec(move || {
                let mut answer = 0u8;
                let sent = libc::send(fd, id.as_ptr().cast(), id.len(), libc::MSG_NOSIGNAL);
                if sent < 0 || libc::recv(fd, (&mut answer as *mut u8).cast(), 1, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                if answer != b'1' {
                    return Err(io::Error::from_raw_os_error(libc::EACCES));
                }
                Ok(())
            });
        }
    }
    command.spawn()
}

/// Whether apps are told apart here at all.
pub fn known() -> bool {
    INIT.lock().unwrap_or_else(PoisonError::into_inner).is_some()
}

/// Ask init for what its `bridge_line.rs` has, by `word`, `with` a file
/// where there is one to give it.
pub fn ask_init(word: &str, with: Option<&OwnedFd>) -> io::Result<Vec<OwnedFd>> {
    let init = INIT.lock().unwrap_or_else(PoisonError::into_inner);
    let line = init.as_ref().ok_or(io::ErrorKind::NotConnected)?;
    const ONE: u32 = std::mem::size_of::<libc::c_int>() as u32;
    let mut part = libc::iovec { iov_base: word.as_ptr() as *mut _, iov_len: word.len() };
    let (mut control, mut answer) = ([0u64; 8], 0u8);
    let mut given = Vec::new();
    // SAFETY: headers all zeroes are valid ones; what they point to lives
    // across the calls, and `control` has room for a few descriptors. Those
    // that come are this program's from then on.
    unsafe {
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        if let Some(file) = with {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(ONE) as _;
            let header = libc::CMSG_FIRSTHDR(&message);
            (*header).cmsg_level = libc::SOL_SOCKET;
            (*header).cmsg_type = libc::SCM_RIGHTS;
            (*header).cmsg_len = libc::CMSG_LEN(ONE) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(header).cast(), file.as_raw_fd());
        }
        if libc::sendmsg(line.as_raw_fd(), &message, libc::MSG_NOSIGNAL) < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut part = libc::iovec { iov_base: (&mut answer as *mut u8).cast(), iov_len: 1 };
        let mut message: libc::msghdr = std::mem::zeroed();
        message.msg_iov = &mut part;
        message.msg_iovlen = 1;
        message.msg_control = control.as_mut_ptr().cast();
        message.msg_controllen = std::mem::size_of_val(&control) as _;
        if libc::recvmsg(line.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC) < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut header = libc::CMSG_FIRSTHDR(&message);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let count = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / ONE as usize;
                for at in 0..count {
                    given.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(libc::CMSG_DATA(header).cast::<libc::c_int>().add(at))));
                }
            }
            header = libc::CMSG_NXTHDR(&message, header);
        }
    }
    if answer == b'1' {
        Ok(given)
    } else {
        Err(io::Error::other("init has none"))
    }
}

/// A process that connected, its account, and how it is held.
pub struct Process {
    pub pid: i32,
    pub uid: u32,
    pub held: Held,
}

pub enum Held {
    /// The process itself.
    Itself(OwnedFd),
    /// It has ended already.
    Ended,
    /// By its number alone: where the kernel, or the bus, has no more.
    Number,
}

impl Process {
    /// What `read` finds of it by its number in /proc. None once it has
    /// ended, also while that was read.
    pub fn look<T>(&self, read: impl FnOnce(i32) -> T) -> Option<T> {
        let found = (!self.ended()).then(|| read(self.pid))?;
        (!self.ended()).then_some(found)
    }

    fn ended(&self) -> bool {
        match &self.held {
            Held::Itself(fd) => {
                let mut asked = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: one pollfd, of a descriptor held open.
                unsafe { libc::poll(&mut asked, 1, 0) != 0 }
            }
            Held::Ended => true,
            Held::Number => false,
        }
    }
}

/// The process at the other end of socket `fd`.
pub fn peer(fd: i32) -> Option<Process> {
    // SAFETY: a `ucred` and a descriptor to be filled, and their sizes; the
    // descriptor is new, and this program's.
    unsafe {
        let mut peer: libc::ucred = std::mem::zeroed();
        let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let asked = libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&mut peer as *mut libc::ucred).cast(), &mut size);
        if asked != 0 || peer.pid <= 0 {
            return None;
        }
        let mut itself: libc::c_int = -1;
        let mut size = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        let asked = libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERPIDFD, (&mut itself as *mut libc::c_int).cast(), &mut size);
        let held = if asked == 0 && itself >= 0 {
            Held::Itself(OwnedFd::from_raw_fd(itself))
        } else if io::Error::last_os_error().raw_os_error() == Some(libc::ENOPROTOOPT) {
            // Linux before 6.5, on another desktop.
            Held::Number
        } else {
            Held::Ended
        };
        Some(Process { pid: peer.pid, uid: peer.uid, held })
    }
}

/// Who a process is, to be allowed something.
#[derive(Debug, PartialEq)]
pub enum Who {
    /// An app that can be asked about, by its whole id (`linux.slack`).
    App(String),
    /// The system's own, or anyone where apps are not told apart.
    Free,
    /// A process that no app's name can be put to.
    Nobody,
}

/// Who `process` is; one that has ended is nobody.
pub fn who(process: &Process) -> Who {
    let known = known();
    let Some(groups) = process.look(groups) else {
        return if known { Who::Nobody } else { Who::Free };
    };
    // SAFETY: it only says which account this is.
    who_in(&groups, process.uid != unsafe { libc::getuid() }, known)
}

fn groups(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default()
}

fn who_in(groups: &str, others: bool, known: bool) -> Who {
    match id_in(groups) {
        _ if !known => Who::Free,
        Some(id) if ["saule.", "linux.", "home."].iter().any(|kind| id.starts_with(kind)) => Who::App(id.to_string()),
        None if others => Who::Free,
        _ => Who::Nobody,
    }
}

/// Which Linux app `process` is of: its entry's id. None for a program
/// started in the Terminal, a service of the bus, or one of the system's.
pub fn of(process: &Process) -> Option<String> {
    app_in(&process.look(groups)?)
}

/// The same by a process's number, for what a window is called: nothing an
/// app is allowed goes by this.
pub fn called(pid: i32) -> Option<String> {
    app_in(&groups(pid))
}

fn app_in(groups: &str) -> Option<String> {
    let id = id_in(groups)?;
    id.strip_prefix("linux.").or_else(|| id.strip_prefix("home.")).map(str::to_string)
}

/// The id in `/proc/PID/cgroup`: of `0::/app/linux.slack-12`, `linux.slack`.
fn id_in(groups: &str) -> Option<&str> {
    let path = groups.lines().find_map(|line| line.strip_prefix("0::/app/"))?;
    let (id, number) = path.split('/').next()?.rsplit_once('-')?;
    (!id.is_empty() && number.parse::<u64>().is_ok()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_who_its_group_says() {
        assert_eq!(id_in("0::/app/linux.org.gnome.Epiphany-12\n"), Some("linux.org.gnome.Epiphany"));
        assert_eq!(id_in("1:name=x:/\n0::/app/home.a-b-3\n"), Some("home.a-b"));
        for other in ["0::/\n", "", "0::/window-manager\n", "0::/app\n", "0::/app/x\n", "0::/app/-1\n", "0::/user/app/linux.x-1\n"] {
            assert_eq!(id_in(other), None, "{other}");
        }
    }

    #[test]
    fn who_may_be_asked_about_is_an_app() {
        assert_eq!(who_in("0::/app/linux.slack-2\n", false, true), Who::App("linux.slack".into()));
        assert_eq!(who_in("0::/app/saule.terminal-2\n", false, true), Who::App("saule.terminal".into()));
        assert_eq!(who_in("0::/app/part.bus-2\n", false, true), Who::Nobody);
        assert_eq!(who_in("0::/\n", true, true), Who::Free, "saule-system's pactl");
        assert_eq!(who_in("0::/\n", false, true), Who::Nobody);
        assert_eq!(who_in("0::/user.slice\n", false, false), Who::Free, "on another desktop");
    }

    #[test]
    fn a_process_that_has_ended_is_nobody() {
        use std::os::unix::net::UnixListener;
        let path = std::env::temp_dir().join(format!("saule-peer-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let script = format!("import socket,sys\ns=socket.socket(socket.AF_UNIX); s.connect('{}'); sys.stdin.read()", path.display());
        let mut child = Command::new("python3").args(["-c", &script]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        let (socket, _) = listener.accept().unwrap();
        let mut process = peer(socket.as_raw_fd()).unwrap();
        assert!(matches!(process.held, Held::Itself(_)));
        assert_eq!((process.pid, process.look(|pid| pid)), (child.id() as i32, Some(child.id() as i32)));
        // It ends while it is looked at.
        assert_eq!(process.look(|_| (drop(child.stdin.take()), child.wait().unwrap())).is_some(), false);
        assert!(process.look(|_| ()).is_none() && of(&process).is_none());
        // Connected by one that had ended before it was asked about.
        let late = peer(socket.as_raw_fd()).unwrap();
        assert!(late.look(|_| ()).is_none());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn init_gives_what_it_is_asked_for() {
        let (ours, init) = line();
        *INIT.lock().unwrap_or_else(PoisonError::into_inner) = Some(ours);
        let answers = answering(init.try_clone().unwrap(), b"1");
        assert!(ask_init("passwords", None).unwrap().is_empty());
        assert_eq!(answers.join().unwrap(), "passwords");
        let answers = answering(init, b"0");
        assert!(ask_init("keep", None).is_err());
        answers.join().unwrap();
        *INIT.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    #[test]
    fn an_app_is_called_by_its_entry_and_where_that_is() {
        assert_eq!(app("slack", false), "linux.slack");
        assert_eq!(app("wine-Programs-Foo Bar", true), "home.wine-Programs-Foo_Bar");
        assert_eq!(app(&"x".repeat(300), false).len(), "linux.".len() + LONGEST);
    }

    /// Two ends of a line, the second as init's.
    fn line() -> (OwnedFd, OwnedFd) {
        let mut ends = [0; 2];
        // SAFETY: an array of two to be filled, each then owned once.
        unsafe {
            let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC;
            assert_eq!(libc::socketpair(libc::AF_UNIX, kind, 0, ends.as_mut_ptr()), 0);
            (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
        }
    }

    fn answering(init: OwnedFd, answer: &'static [u8]) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut said = [0u8; 256];
            // SAFETY: an open descriptor and buffers of the lengths said.
            let read = unsafe { libc::recv(init.as_raw_fd(), said.as_mut_ptr().cast(), said.len(), 0) };
            unsafe { libc::send(init.as_raw_fd(), answer.as_ptr().cast(), answer.len(), 0) };
            String::from_utf8_lossy(&said[..read as usize]).into_owned()
        })
    }

    #[test]
    fn a_program_runs_once_init_has_it_in_its_group() {
        let (ours, init) = line();
        let answers = answering(init, b"1");
        let mut child = start_on(Some(&ours), &mut Command::new("/bin/true"), "linux.slack").unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(answers.join().unwrap(), "linux.slack");
    }

    #[test]
    fn a_program_init_would_not_place_does_not_run() {
        let (ours, init) = line();
        let answers = answering(init, b"0");
        let error = start_on(Some(&ours), &mut Command::new("/bin/true"), "saule.settings").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::EACCES));
        answers.join().unwrap();
        // Nor where init has gone.
        assert!(start_on(Some(&ours), &mut Command::new("/bin/true"), "linux.x").is_err());
        // With no line at all it runs as it is.
        assert!(start_on(None, &mut Command::new("/bin/true"), "linux.x").unwrap().wait().unwrap().success());
    }
}

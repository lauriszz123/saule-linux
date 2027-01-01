//! The start screen: Saule's sun in white on black and a thin bar under
//! it, from the kernel's first framebuffer until the session draws.
//!
//! The kernel draws it (`scripts/patches/linux-*-start-screen.patch`), as
//! it has the screen long before init runs and through a change of
//! drivers. Init only says how far the start has come ([`step`]): the bar
//! goes to where a step's work begins, and on towards where it ends while
//! that is done. What init and the kernel print meanwhile goes to the
//! terminal as ever, unseen: Escape, or V as on a Mac, shows it, and
//! the start goes on in text.
//!
//! The session draws from its first frame on. It says so by making the
//! file `SAULE_STARTED` names, and init leaves black under it, which is
//! what the screen shows between a session that ends (Restart, Log Out: it
//! has faded to black itself) and what comes after.
//!
//! A session that cannot be started at all is said in words
//! (`failure_page.rs`).
//!
//! On a machine started without `quiet`, or with a kernel that has no
//! start screen, there is none of this: the terminal is text, as it was.

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::account::{self, Account};
use crate::{failure, log};

/// The kernel's side: what it is told, and says it shows.
const KERNEL: &str = "/sys/module/fb/parameters/start_screen";
const TERMINAL: &str = "/dev/tty0";
/// Where a session says it draws, a folder it may write in.
const FOLDER: &str = "/run/saule/start";
/// The variable that names the file it makes there.
pub const STARTED: &str = "SAULE_STARTED";

/// Somebody asked for the text: no more is drawn over it.
static TEXT: AtomicBool = AtomicBool::new(false);

/// What the start is at, in the order it comes to them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Init runs: the system moved into memory, the data disk looked for.
    Init,
    /// The data disk mounted, or known not to be there.
    Data,
    /// The apps' disk found: the graphics drivers come next.
    Apps,
    /// The chips have their drivers.
    Graphics,
    /// The session is started.
    Session,
}

impl Step {
    /// How much of the bar is behind it as it begins and as it ends, in
    /// thousandths, and about how long it takes, in milliseconds: measured
    /// on the Iconia tablet, the slowest of the machines with a report.
    fn stretch(self) -> (u32, u32, u32) {
        match self {
            Step::Init => (320, 480, 2000),
            Step::Data => (520, 610, 400),
            Step::Apps => (640, 700, 800),
            Step::Graphics => (720, 760, 300),
            Step::Session => (780, 970, 3000),
        }
    }

    fn said(self) -> String {
        let (reached, toward, ms) = self.stretch();
        format!("{} {} {ms}", reached * 1000, toward * 1000)
    }
}

/// Whether the kernel shows a start screen on this machine.
pub fn there() -> bool {
    fs::read_to_string(KERNEL).is_ok_and(|said| said.trim() != "off")
}

/// The start has come to `step`.
pub fn step(step: Step) {
    tell(&step.said());
}

fn tell(what: &str) {
    if !TEXT.load(Ordering::SeqCst) {
        let _ = fs::write(KERNEL, what);
    }
}

/// The system starting after the installer (*Try It First*): the sun once
/// more, the bar from its beginning. Between other sessions there is only
/// black: a Log Out is no start.
pub fn again() {
    tell("0 900000 1500");
}

/// Watches the keyboard, for who wants to read what is said, until the
/// session draws or [`Watch`] is let go of.
pub struct Watch {
    _stop: Option<OwnedFd>,
}

/// Starts a [`Watch`] before there is a session to watch for: keys only.
pub fn watch() -> Watch {
    watching(None)
}

/// The same for a session about to start as `account`, with what goes in
/// its environment.
///
/// The file is asked for without a start screen too: an update is kept once
/// the new system has shown something (install/src/update.rs).
pub fn watch_for(account: &Account) -> (Watch, (String, String)) {
    let folder = Path::new(FOLDER);
    let up = folder.join("up");
    let _ = fs::create_dir_all(folder);
    let _ = fs::remove_file(&up);
    let _ = account::chown(folder, account.uid, account.gid);
    let _ = account::chmod(folder, 0o700);
    let named = (STARTED.to_string(), up.display().to_string());
    (watching(Some(folder)), named)
}

fn watching(folder: Option<&Path>) -> Watch {
    let nothing = Watch { _stop: None };
    if !there() || TEXT.load(Ordering::SeqCst) {
        return nothing;
    }
    let Some(terminal) = Terminal::open() else {
        return nothing;
    };
    let Some((heard, stop)) = pipe() else {
        return nothing;
    };
    let made = folder.and_then(notices);
    let up = folder.map(|folder| folder.join("up"));
    let started = std::thread::Builder::new()
        .name("start screen".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            loop {
                let made_fd = made.as_ref().map_or(-1, AsRawFd::as_raw_fd);
                let ready = wait([terminal.fd(), made_fd, heard.as_raw_fd()], None);
                if ready[2] {
                    return;
                }
                if up.as_ref().is_some_and(|up| up.exists()) {
                    tell("black");
                    return;
                }
                if ready[0] && terminal.keys().iter().any(|key| wants_text(key)) {
                    show_text();
                    return;
                }
                if ready[1] {
                    // Something else in the folder: only its news read.
                    let mut news = [0u8; 512];
                    // SAFETY: reads into a buffer of that length.
                    unsafe { libc::read(made_fd, news.as_mut_ptr().cast(), news.len()) };
                }
            }
        });
    match started {
        Ok(_) => Watch { _stop: Some(stop) },
        Err(_) => nothing,
    }
}

/// Escape, or V (with Command or without: the terminal is not told of it).
fn wants_text(key: &[u8]) -> bool {
    matches!(key, b"\x1b" | b"v" | b"V")
}

/// The text there has been all along, and the kernel's own.
pub fn show_text() {
    if TEXT.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(terminal) = Terminal::open() else {
        return;
    };
    terminal.text();
    let _ = fs::write("/proc/sys/kernel/printk", "7");
    terminal.print(&for_terminal(&failure::kernel_log()));
    log::info("the start is shown as text, as asked");
}

/// The terminal for a program that talks through it (the debug shell).
pub fn leave_to_shell() {
    if there() {
        TEXT.store(true, Ordering::SeqCst);
        if let Some(terminal) = Terminal::open() {
            terminal.text();
        }
    }
}

/// What is shown fades to black, waited for: what comes next begins there.
pub(crate) fn out() {
    let _ = fs::write(KERNEL, "out");
    let most = Instant::now() + Duration::from_secs(1);
    while Instant::now() < most && shows().starts_with("out") {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Black, and the sign for a system that could not start fading in on it.
pub(crate) fn sign() {
    let _ = fs::write(KERNEL, "failed");
}

/// From here on the terminal is somebody's to write on; whether it was
/// already.
pub(crate) fn take_text() -> bool {
    TEXT.swap(true, Ordering::SeqCst)
}

fn shows() -> String {
    fs::read_to_string(KERNEL).unwrap_or_default()
}

/// Plain lines as a terminal in raw mode wants them.
pub(crate) fn for_terminal(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

/// The screen's terminal, its keys read as they come and not echoed: a
/// password typed as a session starts again is not left in its text.
pub(crate) struct Terminal(fs::File);

impl Terminal {
    pub(crate) fn open() -> Option<Terminal> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK)
            .open(TERMINAL)
            .ok()?;
        // SAFETY: `file` is an open terminal, and `mode` is filled before
        // it is read.
        unsafe {
            let mut mode: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(file.as_raw_fd(), &mut mode) != 0 {
                return None;
            }
            mode.c_lflag &= !(libc::ICANON | libc::ECHO);
            mode.c_iflag &= !libc::ICRNL;
            mode.c_cc[libc::VMIN] = 0;
            mode.c_cc[libc::VTIME] = 0;
            libc::tcsetattr(file.as_raw_fd(), libc::TCSANOW, &mode);
        }
        Some(Terminal(file))
    }

    pub(crate) fn fd(&self) -> libc::c_int {
        self.0.as_raw_fd()
    }

    /// The keys pressed since, each by what it sends.
    pub(crate) fn keys(&self) -> Vec<Vec<u8>> {
        let mut bytes = [0u8; 256];
        // SAFETY: reads into a buffer of that length.
        let read = unsafe { libc::read(self.fd(), bytes.as_mut_ptr().cast(), bytes.len()) };
        keys_in(&bytes[..read.max(0) as usize])
    }

    pub(crate) fn print(&self, text: &str) {
        let mut rest = text.as_bytes();
        while !rest.is_empty() {
            match (&self.0).write(rest) {
                Ok(0) => return,
                Ok(written) => rest = &rest[written..],
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return,
            }
        }
    }

    /// In text mode, with a keyboard, and a line's keys as a shell has them.
    pub(crate) fn text(&self) {
        crate::console::text_mode();
        // SAFETY: as in `open`.
        unsafe {
            let mut mode: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(self.fd(), &mut mode) == 0 {
                mode.c_oflag |= libc::OPOST | libc::ONLCR;
                libc::tcsetattr(self.fd(), libc::TCSANOW, &mode);
            }
        }
    }

    pub(crate) fn size(&self) -> (usize, usize) {
        // SAFETY: fills the structure given.
        let size = unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            libc::ioctl(self.fd(), libc::TIOCGWINSZ, &mut size);
            size
        };
        match (size.ws_row, size.ws_col) {
            (0, _) | (_, 0) => (25, 80),
            (rows, columns) => (rows.into(), columns.into()),
        }
    }
}

/// What was read off a terminal, a key at a time: an arrow's `ESC [ A` is
/// one key, and not Escape.
fn keys_in(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut keys = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let mut end = at + 1;
        if bytes[at] == 0x1b && matches!(bytes.get(at + 1), Some(b'[' | b'O')) {
            end = at + 2;
            while end < bytes.len() && !(0x40..=0x7e).contains(&bytes[end]) {
                end += 1;
            }
            // `ESC [ [ A`, the terminal's own F1, ends a letter later.
            if bytes.get(at + 2) == Some(&b'[') {
                end += 1;
            }
            end = (end + 1).min(bytes.len());
        }
        keys.push(bytes[at..end].to_vec());
        at = end;
    }
    keys
}

/// Waits until one of `fds` (-1: none) can be read, or for `most`.
fn wait(fds: [libc::c_int; 3], most: Option<Duration>) -> [bool; 3] {
    let mut polled = fds.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
    let ms = most.map_or(-1, |most| most.as_millis().clamp(1, i32::MAX as u128) as libc::c_int);
    // SAFETY: three structures, and their number.
    unsafe { libc::poll(polled.as_mut_ptr(), 3, ms) };
    polled.map(|one| one.revents != 0)
}

/// Told of files made in `folder`.
fn notices(folder: &Path) -> Option<OwnedFd> {
    let path = CString::new(folder.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: a new descriptor, owned here; `path` is NUL-terminated.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK);
        if fd < 0 {
            return None;
        }
        let fd = OwnedFd::from_raw_fd(fd);
        let added = libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), libc::IN_CREATE);
        (added >= 0).then_some(fd)
    }
}

fn pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: fills the two descriptors, owned here from then on.
    unsafe {
        (libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) == 0)
            .then(|| (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_never_goes_back() {
        // The kernel's own stretch ends at 300 (its patch).
        let mut ended = 300;
        for step in [Step::Init, Step::Data, Step::Apps, Step::Graphics, Step::Session] {
            let (reached, toward, ms) = step.stretch();
            assert!(reached >= ended, "{step:?}");
            assert!(toward > reached && toward < 1000 && ms > 0, "{step:?}");
            ended = toward;
        }
        assert_eq!(Step::Session.said(), "780000 970000 3000");
    }

    #[test]
    fn escape_is_told_from_an_arrow() {
        let keys = keys_in(b"a\x1b[A\x1b[[A\x1b[3~v\x1b");
        assert_eq!(keys, [&b"a"[..], b"\x1b[A", b"\x1b[[A", b"\x1b[3~", b"v", b"\x1b"]);
        assert_eq!(keys.iter().filter(|key| wants_text(key)).count(), 2);
        assert!(!wants_text(b"\x1b[A"));
    }
}

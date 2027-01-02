//! Who may open a microphone, a camera and the device that types and
//! points (`/dev/uinput`): an app that does waits, in its `open`, for the
//! answer to a question, and goes on by itself once it is allowed.
//!
//! The kernel holds the opening back (fanotify's `FAN_OPEN_PERM`) and says
//! which process it is of; its control group says which app that is
//! (`apart.rs`). Only the devices named here are marked, each as it comes
//! (`seat.rs`): no file ever is.
//!
//! It is init's own because of what the kernel does as the one that answers
//! ends: everything waiting, and all that comes after, is let through. Init
//! does not end. What it needs is read from files, never waited for, so
//! that the system's own sound is not held up by a question.
//!
//! The answers there are already are saule-system's (`permissions`, among
//! what it says to the session). Where there is none, the window manager
//! asks. In [`FOLDER`]:
//!
//!   asks            init's: a line a question, `NUMBER\tAPP\tWHAT`
//!   session/shown   the window manager's: `NUMBER\twait|yes|no|later`, a
//!                   line each (`later`: put away unanswered), written again every second or two while any waits
//!
//! Nobody waits for good: a question the window manager does not take up in
//! [`TAKEN_UP`], one it stops speaking of, and all of them once it has said
//! nothing for [`SILENT`] or has ended, are refused that once, and asked the
//! next time. Of one app no more than [`EACH`] openings wait, the rest are
//! refused at once: each that waits is a descriptor init holds.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use crate::account::{self, Account};
use crate::{cmdline, log};

const FOLDER: &str = "/run/saule/gate";
const PERMISSIONS: &str = "/run/saule/system/permissions";

/// The device the kernel is tried with, for a moment.
const TRIED: &str = "/dev/.saule-gate";

const TAKEN_UP: Duration = Duration::from_secs(10);
const SILENT: Duration = Duration::from_secs(8);
/// How often the window manager's word is looked at while an app waits.
const LOOKS: libc::c_int = 150;
/// How long saule-system may take to write an answer down.
const WRITTEN: Duration = Duration::from_secs(5);
/// More apps' questions than this at once are refused.
const MOST: usize = 32;
/// As are more openings that wait, of one app and of all: each holds a
/// descriptor of init's, which has room for 1024.
const EACH: usize = 16;
const IN_ALL: usize = 160;

/// The part of the bridge that plays and records for apps that use
/// PulseAudio, which asks for each of them itself
/// (`../../wayland/src/sound_gate.rs`).
const SOUND: &str = "part.sound";

/// The kernel's line, once there is one.
static LINE: OnceLock<OwnedFd> = OnceLock::new();

/// What opening `/dev/<relative>` needs, as saule-system's `permissions.rs`
/// calls it: none for a device anyone its group lets may open.
pub fn what(relative: &str) -> Option<&'static str> {
    if relative == "uinput" {
        return Some("control");
    }
    if ["video", "media", "v4l"].iter().any(|kind| relative.starts_with(kind)) {
        return Some("camera");
    }
    // `pcmC0D0c` records; `pcmC0D0p` plays.
    let pcm = relative.strip_prefix("snd/pcmC")?;
    pcm.ends_with('c').then_some("microphone")
}

/// Before any device is marked.
pub fn start() {
    // However many come at once: the kernel lets through an opening that its
    // line has no room for.
    let flags = libc::FAN_CLASS_CONTENT | libc::FAN_CLOEXEC | libc::FAN_NONBLOCK | libc::FAN_UNLIMITED_QUEUE;
    // Opened by the kernel for whoever answers, too: without waiting for a
    // card in use, which would hold up every other app's answer.
    let opened = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_CLOEXEC;
    // SAFETY: a plain call; a descriptor it gives is nobody else's.
    let fd = unsafe { libc::fanotify_init(flags, opened as libc::c_uint) };
    if fd < 0 {
        log::warn(&format!("no app can be asked about: {}", io::Error::last_os_error()));
        return;
    }
    // SAFETY: as above.
    let line = LINE.get_or_init(|| unsafe { OwnedFd::from_raw_fd(fd) });
    if !holds(line.as_raw_fd(), Path::new(TRIED)) {
        STOPPED.store(true, Ordering::Relaxed);
        log::warn("no app can be asked about: this kernel lets the openings of devices through");
        return;
    }
    let run = std::thread::Builder::new().name("gate".into()).stack_size(128 * 1024).spawn(move || Gate::new(line.as_raw_fd()).run());
    if let Err(error) = run {
        // What is marked from here on would wait for nobody.
        STOPPED.store(true, Ordering::Relaxed);
        log::warn(&format!("no app can be asked about: {error}"));
    }
}

/// Whether the kernel holds back the opening of a device that is marked, as
/// one without this system's change to it (`scripts/patches`) does not:
/// tried with a second `/dev/null`, made for it at `path`, which is refused.
fn holds(line: i32, path: &Path) -> bool {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mark = libc::FAN_MARK_DONT_FOLLOW;
    // SAFETY: a path that lives across the calls.
    let made = unsafe {
        libc::unlink(name.as_ptr());
        libc::mknod(name.as_ptr(), libc::S_IFCHR | 0o600, libc::makedev(1, 3)) == 0
            && libc::fanotify_mark(line, libc::FAN_MARK_ADD | mark, libc::FAN_OPEN_PERM, libc::AT_FDCWD, name.as_ptr()) == 0
    };
    let opened = path.to_path_buf();
    let tried = made.then(|| std::thread::Builder::new().stack_size(64 * 1024).spawn(move || fs::File::open(opened).is_err()).ok()).flatten();
    let refused = tried.is_some_and(|tried| {
        let mut ready = libc::pollfd { fd: line, events: libc::POLLIN, revents: 0 };
        // Until the kernel speaks of it, or it is open.
        while !tried.is_finished() {
            // SAFETY: one pollfd, and an event read into a struct of its size.
            unsafe {
                if libc::poll(&mut ready, 1, 1) < 1 {
                    continue;
                }
                let mut event: libc::fanotify_event_metadata = std::mem::zeroed();
                let size = std::mem::size_of_val(&event);
                if libc::read(line, (&raw mut event).cast(), size) == size as isize && event.fd >= 0 {
                    let no = libc::fanotify_response { fd: event.fd, response: libc::FAN_DENY };
                    libc::write(line, (&raw const no).cast(), std::mem::size_of_val(&no));
                    libc::close(event.fd);
                }
            }
        }
        tried.join().unwrap_or(false)
    });
    // SAFETY: as above.
    unsafe {
        libc::fanotify_mark(line, libc::FAN_MARK_REMOVE | mark, libc::FAN_OPEN_PERM, libc::AT_FDCWD, name.as_ptr());
        libc::unlink(name.as_ptr());
    }
    refused
}

static STOPPED: AtomicBool = AtomicBool::new(false);

/// Have the device at `path` opened only by who may. False where that
/// cannot be: it is then to stay root's.
pub fn hold(path: &Path) -> bool {
    let Some(line) = LINE.get().filter(|_| !STOPPED.load(Ordering::Relaxed)) else {
        return false;
    };
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: a path that lives across the call.
    let marked = unsafe {
        libc::fanotify_mark(line.as_raw_fd(), libc::FAN_MARK_ADD | libc::FAN_MARK_DONT_FOLLOW, libc::FAN_OPEN_PERM, libc::AT_FDCWD, name.as_ptr())
    };
    if marked != 0 {
        log::warn(&format!("{} is closed to apps: {}", path.display(), io::Error::last_os_error()));
    }
    marked == 0
}

/// How many window managers have ended.
static ENDED: AtomicU64 = AtomicU64::new(0);

/// The window manager ended: what it was asking is not asked by the next.
pub fn session_ended() {
    ENDED.fetch_add(1, Ordering::Relaxed);
}

/// The folder the questions are in, for the window manager's account.
pub fn folder() {
    let session = Path::new(FOLDER).join("session");
    let made = fs::create_dir_all(&session);
    let owner = Account::find(cmdline::USER);
    let done = made.and_then(|()| match owner {
        Some(owner) => account::chown(&session, owner.uid, owner.gid).and_then(|()| account::chmod(&session, 0o700)),
        None => Ok(()),
    });
    if let Err(error) = done {
        log::warn(&format!("no app can be asked about: {FOLDER}: {error}"));
    }
}

/// An opening that waits: the number the kernel knows it by, which a
/// descriptor of ours holds (`/dev/null`, in the device's place).
struct Opening(OwnedFd);

struct Question {
    number: u64,
    app: String,
    what: &'static str,
    since: Instant,
    /// How many window managers had ended as it was asked.
    ended: u64,
    /// Whether the window manager has spoken of it.
    taken: bool,
    waiting: Vec<Opening>,
}

/// What is to be done with an opening.
#[derive(Debug, PartialEq)]
enum Is {
    Let,
    Refused,
    /// To be asked about, as this app.
    Asked(String),
}

/// What the window manager says of a question.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Said {
    Wait,
    Yes,
    No,
    Later,
}

struct Gate {
    line: i32,
    count: u64,
    questions: Vec<Question>,
    /// Answers given that saule-system has not written down yet.
    given: HashMap<(String, &'static str), (bool, Instant)>,
    null: Option<fs::File>,
    session: u32,
    word: Word,
}

impl Gate {
    fn new(line: i32) -> Gate {
        Gate {
            line,
            count: 0,
            questions: Vec::new(),
            given: HashMap::new(),
            null: fs::File::open("/dev/null").ok(),
            session: Account::find(cmdline::USER).map_or(0, |account| account.uid),
            word: Word::default(),
        }
    }

    /// For good. Nothing in it ends it: init is built to abort on a panic,
    /// so one here would end the computer, as in any of init's threads, and
    /// leave no opening waiting; and nothing it does can panic, whatever an
    /// app or the window manager writes.
    fn run(mut self) -> ! {
        // Signals are for the main thread (see `power.rs`).
        // SAFETY: a full set, applied to this thread only.
        unsafe {
            let mut all: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&mut all);
            libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
            // Before an app's thousand threads: the sound service's opening is
            // in the same line as theirs. This thread's alone, as the kernel
            // has it.
            libc::setpriority(libc::PRIO_PROCESS, 0, -15);
        }
        loop {
            let mut ready = libc::pollfd { fd: self.line, events: libc::POLLIN, revents: 0 };
            let wait = if self.questions.is_empty() { -1 } else { LOOKS };
            // SAFETY: one pollfd, of a descriptor that is open for good.
            if unsafe { libc::poll(&mut ready, 1, wait) } > 0 {
                self.read();
            }
            if !self.questions.is_empty() {
                let now = Instant::now();
                let shown = self.word.read(&Path::new(FOLDER).join("session/shown"), now);
                self.settle(shown.as_deref(), now);
            }
        }
    }

    fn read(&mut self) {
        // As aligned as an event's metadata must be.
        let mut buffer = [0u64; 512];
        // SAFETY: the buffer is ours and its length is passed.
        let read = unsafe { libc::read(self.line, buffer.as_mut_ptr().cast(), std::mem::size_of_val(&buffer)) };
        let Ok(read) = usize::try_from(read) else {
            return;
        };
        let size = std::mem::size_of::<libc::fanotify_event_metadata>();
        let mut at = 0;
        while at + size <= read {
            // SAFETY: within what was read, which the kernel filled with
            // whole events.
            let event: libc::fanotify_event_metadata = unsafe { std::ptr::read_unaligned(buffer.as_ptr().cast::<u8>().add(at).cast()) };
            if event.vers != libc::FANOTIFY_METADATA_VERSION || (event.event_len as usize) < size {
                return;
            }
            at += event.event_len as usize;
            // One whose device could not be opened (a card in use) has been
            // refused by the kernel.
            if event.fd < 0 {
                continue;
            }
            // SAFETY: a descriptor the kernel just made for this process.
            let device = unsafe { OwnedFd::from_raw_fd(event.fd) };
            self.came(device, event.pid);
        }
    }

    fn came(&mut self, device: OwnedFd, pid: libc::pid_t) {
        let what = name_of(&device).and_then(|name| what(&name));
        // The device is let go of at once: a microphone is opened by one at
        // a time, and the app's own opening comes after. Its number stays
        // taken, as the kernel knows the opening by it.
        let held = self.null.as_ref().is_some_and(|null| {
            // SAFETY: two open descriptors; the first is put in the place
            // of the second, which `device` goes on owning.
            unsafe { libc::dup3(null.as_raw_fd(), device.as_raw_fd(), libc::O_CLOEXEC) >= 0 }
        });
        let opening = Opening(device);
        let Some(what) = what.filter(|_| held) else {
            self.answer(opening, false);
            return;
        };
        let asked = self.judge(pid, what);
        match asked {
            Is::Asked(_) if only_looks(pid) => self.answer(opening, false),
            Is::Let => self.answer(opening, true),
            Is::Refused => self.answer(opening, false),
            Is::Asked(app) => self.ask(app, what, opening),
        }
    }

    fn judge(&mut self, pid: libc::pid_t, what: &'static str) -> Is {
        let groups = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default();
        let uid = fs::metadata(format!("/proc/{pid}")).map(|about| about.uid()).ok();
        let answers = fs::read_to_string(PERMISSIONS).unwrap_or_default();
        let is = judge(&groups, uid, self.session, what, &answers);
        if let Is::Asked(app) = &is {
            return match self.given.get(&(app.clone(), what)) {
                Some((true, at)) if at.elapsed() < WRITTEN => Is::Let,
                Some((false, at)) if at.elapsed() < WRITTEN => Is::Refused,
                _ => is,
            };
        }
        is
    }

    fn ask(&mut self, app: String, what: &'static str, opening: Opening) {
        let of = |one: &Question| one.waiting.len();
        let its = self.questions.iter().filter(|one| one.app == app).map(of).sum::<usize>();
        if its >= EACH || self.questions.iter().map(of).sum::<usize>() >= IN_ALL {
            self.answer(opening, false);
            return;
        }
        if let Some(same) = self.questions.iter_mut().find(|one| one.app == app && one.what == what) {
            same.waiting.push(opening);
            return;
        }
        if self.questions.len() >= MOST {
            self.answer(opening, false);
            return;
        }
        self.count += 1;
        log::info(&format!("{app} is asked about: {what}"));
        self.questions.push(Question { number: self.count, app, what, since: Instant::now(), ended: ENDED.load(Ordering::Relaxed), taken: false, waiting: vec![opening] });
        self.say();
    }

    /// Act on what the window manager says, if it says anything.
    fn settle(&mut self, shown: Option<&str>, now: Instant) {
        let mut over = Vec::new();
        let ended = ENDED.load(Ordering::Relaxed);
        let how = |one: &Question| match one.ended == ended {
            true => stands(one.number, one.taken, now.duration_since(one.since), shown),
            false => Some(None),
        };
        self.questions.retain_mut(|one| match how(one) {
            None => {
                one.taken = one.taken || said(shown.unwrap_or(""), one.number).is_some();
                true
            }
            Some(end) => {
                over.push((std::mem::take(&mut one.app), one.what, end, std::mem::take(&mut one.waiting)));
                false
            }
        });
        if over.is_empty() {
            return;
        }
        for (app, what, end, waiting) in over {
            if let Some(yes) = end {
                self.given.retain(|_, (_, at)| at.elapsed() < WRITTEN);
                self.given.insert((app, what), (yes, Instant::now()));
            }
            for opening in waiting {
                self.answer(opening, end == Some(true));
            }
        }
        self.say();
    }

    /// Write down the questions there are.
    fn say(&self) {
        let text: String = self.questions.iter().map(|one| format!("{}\t{}\t{}\n", one.number, one.app, one.what)).collect();
        let (file, part) = (Path::new(FOLDER).join("asks"), Path::new(FOLDER).join("asks.part"));
        let done = fs::write(&part, text)
            .and_then(|()| match Account::find(cmdline::USER) {
                Some(owner) => account::chown(&part, 0, owner.gid).and_then(|()| account::chmod(&part, 0o640)),
                None => account::chmod(&part, 0o600),
            })
            .and_then(|()| fs::rename(&part, &file));
        if let Err(error) = done {
            log::warn(&format!("an app could not be asked about: {error}"));
        }
    }

    fn answer(&self, opening: Opening, yes: bool) {
        let answer = libc::fanotify_response { fd: opening.0.as_raw_fd(), response: if yes { libc::FAN_ALLOW } else { libc::FAN_DENY } };
        // SAFETY: a whole response and its size. It fails where the app was
        // ended as it waited, which needs no answer.
        unsafe { libc::write(self.line, (&answer as *const libc::fanotify_response).cast(), std::mem::size_of_val(&answer)) };
    }
}

/// What the kernel calls an open device (`snd/pcmC0D0c`): by its numbers, as
/// its path is another one in an app's own view of the disk.
fn name_of(device: &OwnedFd) -> Option<String> {
    // SAFETY: an open descriptor, and a struct of ours that is filled.
    let about = unsafe {
        let mut about: libc::stat = std::mem::zeroed();
        (libc::fstat(device.as_raw_fd(), &mut about) == 0).then_some(about)?
    };
    let (major, minor) = (libc::major(about.st_rdev), libc::minor(about.st_rdev));
    let says = fs::read_to_string(format!("/sys/dev/char/{major}:{minor}/uevent")).ok()?;
    says.lines().find_map(|line| line.strip_prefix("DEVNAME=")).map(str::to_string)
}

/// Whether the process of account `uid`, in `groups`, may open a device for
/// `what`, as `answers` stand.
fn judge(groups: &str, uid: Option<u32>, session: u32, what: &str, answers: &str) -> Is {
    let Some(app) = app_in(groups) else {
        // No app: the system's own, and the window manager.
        return if uid == Some(0) || uid == Some(session) { Is::Let } else { Is::Refused };
    };
    if app == SOUND && what == "microphone" {
        return Is::Let;
    }
    if !["saule.", "linux.", "home."].iter().any(|kind| app.starts_with(kind)) {
        return Is::Refused;
    }
    match answer(answers, app, what) {
        Some(true) => Is::Let,
        Some(false) => Is::Refused,
        None => Is::Asked(app.to_string()),
    }
}

/// The app in `/proc/PID/cgroup`: of `0::/app/linux.slack-12`,
/// `linux.slack`; `?` for one of the apps' that names none.
fn app_in(groups: &str) -> Option<&str> {
    let path = groups.lines().find_map(|line| line.strip_prefix("0::/app/"))?;
    let app = path.split('/').next().and_then(|group| group.rsplit_once('-')).map(|(app, _)| app);
    Some(app.unwrap_or("?"))
}

/// Whether a process only looks at which devices there are, for no one who
/// asked for one: GStreamer's list of what it can do, which any app that
/// plays a film makes as it first starts, tries every camera. Refused, it
/// leaves out nothing but coders a camera never is.
fn only_looks(pid: libc::pid_t) -> bool {
    fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|program| program.file_name().is_some_and(|name| name == "gst-plugin-scanner"))
}

/// What `app` was answered about `what`, if it was.
fn answer(answers: &str, app: &str, what: &str) -> Option<bool> {
    answers.lines().find_map(|line| {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            [one, thing, said] if one == app && thing == what => Some(said == "yes"),
            _ => None,
        }
    })
}

fn said(shown: &str, number: u64) -> Option<Said> {
    shown.lines().find_map(|line| {
        let (one, word) = line.split_once('\t')?;
        if one.parse() != Ok(number) {
            return None;
        }
        match word {
            "wait" => Some(Said::Wait),
            "yes" => Some(Said::Yes),
            "no" => Some(Said::No),
            "later" => Some(Said::Later),
            _ => None,
        }
    })
}

/// How question `number` stands, asked `past` ago and `taken` up or not:
/// none while it waits; else the answer, or that it ended without one.
fn stands(number: u64, taken: bool, past: Duration, shown: Option<&str>) -> Option<Option<bool>> {
    match said(shown.unwrap_or(""), number) {
        Some(Said::Yes) => Some(Some(true)),
        Some(Said::No) => Some(Some(false)),
        Some(Said::Later) => Some(None),
        Some(Said::Wait) => None,
        None if taken || past >= TAKEN_UP => Some(None),
        None => None,
    }
}

/// The window manager's word: when its file was last written, as the file
/// has it, and since when that has stood, by a clock nobody sets.
#[derive(Default)]
struct Word(Option<(SystemTime, Instant)>);

impl Word {
    /// What it says, unless it has been silent too long.
    fn read(&mut self, path: &Path, now: Instant) -> Option<String> {
        let (written, text) = read_shown(path)?;
        let since = match self.0 {
            Some((before, since)) if before == written => since,
            _ => now,
        };
        self.0 = Some((written, since));
        (now.duration_since(since) <= SILENT).then_some(text)
    }
}

fn read_shown(path: &Path) -> Option<(SystemTime, String)> {
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
    let about = file.metadata().ok()?;
    if !about.is_file() {
        return None;
    }
    let mut text = String::new();
    file.take(16 << 10).read_to_string(&mut text).ok()?;
    Some((about.modified().ok()?, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_records_films_or_types_is_held() {
        for (device, needs) in [
            ("snd/pcmC0D0c", Some("microphone")),
            ("snd/pcmC7D1c", Some("microphone")),
            ("snd/pcmC0D0p", None),
            ("snd/controlC0", None),
            ("snd/timer", None),
            ("video0", Some("camera")),
            ("media1", Some("camera")),
            ("v4l-subdev0", Some("camera")),
            ("uinput", Some("control")),
            ("input/event3", None),
            ("dri/card0", None),
            ("null", None),
            ("sda", None),
        ] {
            assert_eq!(what(device), needs, "{device}");
        }
    }

    #[test]
    fn an_app_is_let_through_refused_or_asked_about() {
        let answers = "linux.slack\tmicrophone\tyes\nlinux.slack\tcamera\tno\n";
        let of = |groups: &str, uid, what| judge(groups, uid, 100, what, answers);
        assert_eq!(of("0::/app/linux.slack-4\n", Some(1000), "microphone"), Is::Let);
        assert_eq!(of("0::/app/linux.slack-4\n", Some(1000), "camera"), Is::Refused);
        assert_eq!(of("0::/app/linux.slack-4\n", Some(1000), "control"), Is::Asked("linux.slack".into()));
        assert_eq!(of("0::/app/linux.sla-4/below\n", Some(1000), "microphone"), Is::Asked("linux.sla".into()));
        // As another account, it is the same app.
        assert_eq!(of("0::/app/linux.slack-4\n", Some(0), "camera"), Is::Refused);
        // The sound server records for apps it asks about itself.
        assert_eq!(of("0::/app/part.sound-2\n", Some(1000), "microphone"), Is::Let);
        assert_eq!(of("0::/app/part.sound-2\n", Some(1000), "camera"), Is::Refused);
        assert_eq!(of("0::/app/part.bus-2\n", Some(1000), "microphone"), Is::Refused);
        assert_eq!(of("0::/app/odd\n", Some(0), "microphone"), Is::Refused);
        // Root's own, the window manager's, and a process of the person's
        // that no app started.
        assert_eq!(of("0::/\n", Some(0), "microphone"), Is::Let);
        assert_eq!(of("0::/window-manager\n", Some(100), "control"), Is::Let);
        assert_eq!(of("0::/\n", Some(1000), "microphone"), Is::Refused);
        assert_eq!(of("", None, "microphone"), Is::Refused);
    }

    /// An app that opens from more threads than may wait takes none of what
    /// init needs, and no other app's place.
    #[test]
    fn no_app_has_more_openings_waiting_than_its_share() {
        use std::io::Read;
        let (mut heard, line) = std::os::unix::net::UnixStream::pair().unwrap();
        heard.set_nonblocking(true).unwrap();
        let mut gate = Gate::new(line.as_raw_fd());
        let one = || Opening(fs::File::open("/dev/null").unwrap().into());
        let waiting = |gate: &Gate| gate.questions.iter().map(|one| one.waiting.len()).sum::<usize>();
        let mut refused = || {
            let mut answers = Vec::new();
            let _ = heard.read_to_end(&mut answers);
            assert!(answers.chunks(8).all(|one| one[4..] == libc::FAN_DENY.to_ne_bytes()));
            answers.len() / std::mem::size_of::<libc::fanotify_response>()
        };
        let mut no = 0;
        for turn in 0..1500 {
            gate.ask("linux.greedy".into(), ["control", "camera", "microphone"][turn % 3], one());
            no += refused();
        }
        assert_eq!((waiting(&gate), no), (EACH, 1500 - EACH));
        gate.ask("linux.other".into(), "camera", one());
        assert_eq!((waiting(&gate), refused()), (EACH + 1, 0));
        // Many apps together, neither.
        for app in 0..MOST {
            for _ in 0..EACH {
                gate.ask(format!("home.{app}"), "camera", one());
                refused();
            }
        }
        assert_eq!(waiting(&gate), IN_ALL);
        assert!(IN_ALL + 200 < 1024, "room for the rest of init's");
    }

    #[test]
    fn nothing_written_ends_the_loop() {
        let mut seed = 7u32;
        let pieces = ["0::/app/", "-", "/", "\t", "\n", "1", "linux.a", "wait", "yes", "é", "\0", "99999999999999999999999", "snd/pcmC", "c"];
        for _ in 0..20_000 {
            let text: String = (0..8)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    pieces[(seed >> 16) as usize % pieces.len()]
                })
                .collect();
            let _ = (app_in(&text), what(&text), said(&text, 1), answer(&text, "linux.a", "camera"));
            let _ = judge(&text, Some(1000), 100, "camera", &text);
            let _ = stands(1, true, Duration::MAX, Some(&text));
        }
    }

    #[test]
    fn nobody_waits_for_good() {
        let (soon, late) = (Duration::from_secs(1), TAKEN_UP);
        // Not taken up yet, and never.
        assert_eq!(stands(3, false, soon, None), None);
        assert_eq!(stands(3, false, late, None), Some(None));
        assert_eq!(stands(3, false, late, Some("4\twait\n")), Some(None));
        // On the screen, for as long as it takes.
        assert_eq!(stands(3, true, late * 100, Some("3\twait\n")), None);
        assert_eq!(stands(3, true, soon, Some("2\tno\n3\tyes\n")), Some(Some(true)));
        assert_eq!(stands(3, true, soon, Some("3\tno\n")), Some(Some(false)));
        assert_eq!(stands(3, false, soon, Some("3\tlater\n")), Some(None));
        // Put away, or the window manager gone.
        assert_eq!(stands(3, true, soon, Some("")), Some(None));
        assert_eq!(stands(3, true, soon, None), Some(None));
    }

    #[test]
    fn a_window_manager_that_went_silent_says_nothing() {
        let file = std::env::temp_dir().join(format!("saule-gate-{}", std::process::id()));
        fs::write(&file, "1\twait\n").unwrap();
        let (mut word, now) = (Word::default(), Instant::now());
        assert_eq!(word.read(&file, now).as_deref(), Some("1\twait\n"));
        assert_eq!(word.read(&file, now + SILENT).as_deref(), Some("1\twait\n"));
        // Whatever the machine's clock says of the file.
        assert_eq!(word.read(&file, now + SILENT * 2), None);
        let ahead = SystemTime::now() + SILENT * 100;
        fs::File::options().write(true).open(&file).unwrap().set_modified(ahead).unwrap();
        assert_eq!(word.read(&file, now + SILENT * 2).as_deref(), Some("1\twait\n"));
        assert_eq!(word.read(&file, now + SILENT * 4), None);
        let _ = fs::remove_file(&file);
        assert_eq!(word.read(&file, now), None);
    }
}

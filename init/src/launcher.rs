//! Starting apps, for the session.
//!
//! The window manager draws the screen and reads the keyboard, so its
//! account (`display`) is in the groups those devices belong to. An app it
//! started itself would be its child, the same account with the same
//! groups, and could read the keyboard behind its back. So it doesn't start
//! apps: it asks init to, and init starts them as the person's account
//! (`person.rs`), which is in none of those groups, with nothing of the
//! window manager's about them but the environment a program needs.
//!
//! It asks the way `saule-system` is asked: a file dropped in a folder,
//! [`FOLDER`]`/requests`, which is the session's account's alone, mode
//! 0700, so who is asking is the kernel's to say and not the request's.
//! A request is one line, its fields set apart by tabs ([`fields`]):
//!
//!   launch  ID  PROGRAM  [a:ARGUMENT]…  [e:NAME=VALUE]…
//!   kill    PID                 end an app started here, at once
//!   forget  ID                  an app that ended has been seen to
//!   linux-apps  on|off  [e:NAME=VALUE]…
//!                               the bridge Linux apps' windows come
//!                               through ([`BRIDGE`]) run, or not
//!   linux-app   ID  [LINK]      the Linux app whose desktop entry is
//!                               ID opened, by the bridge (Spotlight),
//!                               with a link of its own (claude://…)
//!                               or the path of a file
//!   linux-media BUS BUTTON      a Linux app's player (`org.mpris.…`)
//!                               played, paused, skipped (Now Playing)
//!   search                      the search agent ([`SEARCH`]) run, if it
//!                               is not: listed in the answer as the app
//!                               `search`
//!
//! `ID` is the asker's own number for the app, by which it finds it in the
//! answer: [`FOLDER`]`/apps`, a line for each app asked for and not yet
//! forgotten,
//!
//!   ID  PID  running
//!   ID  PID  ended   CODE       below 0 when a signal ended it: that
//!                              signal's number (-15, -9, -11)
//!   ID  0    refused REASON     never started
//!
//! Only a program in [`APPS`] is started: an app that is installed, not
//! whatever path was asked for.
//!
//! The apps are init's children. Its main loop, which reaps every process,
//! says when one has ended ([`reaped`]); they are ended with the session
//! ([`session_ended`]), and what they print goes where the session's does
//! ([`session_started`]).
//!
//! The apps reach the window manager through its services, sockets in a
//! folder ([`SERVICES`]) that Saule makes for their owner alone. Here it is
//! the session's to publish in and the person's to connect to, which init
//! sees to: see [`open_services`].

use std::ffi::CString;
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::account::{self, Account, Switch};
use crate::standing::{self, Standing};
use crate::{apart, disk, groups, log, person, storage, system};

pub const FOLDER: &str = "/run/saule/launcher";
/// Where the session's services are published, and its apps find them.
pub const SERVICES: &str = "/run/saule/services";
/// The apps that are installed: the only programs started.
const APPS: &str = "/bin/apps";
/// The web browser, and where saule-system is told that it was opened.
const WEB: &str = "/bin/apps/web";
const ASK_ENGINE: &str = "/run/saule/system/requests/engine";
/// The search agent (saule-linux's `agents/search`): what Spotlight finds
/// among the person's files, which the window manager does not read. It
/// runs as the person, as the apps do, and is one of them in the answer,
/// as `search`, so that it ends with the session and the window manager
/// knows its process (it takes the agent's offer from that one only).
const SEARCH: &str = "/bin/saule-search";

/// The Wayland bridge (saule-linux's `wayland/`): Linux apps' windows as
/// the display server's. Run as the person while Settings has Linux apps
/// on, started again if it fails (not when it keeps failing); and while it
/// runs, every app is told where it is, so that what is started from a
/// terminal finds it.
const BRIDGE: &str = "/bin/saule-wayland";

/// The sound library's settings but for a home's (scripts/mkinitramfs.sh).
const ALSA_SYSTEM: &str = "/usr/share/alsa/alsa-system.conf";

const BRIDGE_ID: &str = "part.bridge";

/// What an app is told while the bridge runs.
const BRIDGE_ENV: [(&str, &str); 14] = [
    // Flatpak's apps too, for "Open With" and its like.
    ("XDG_DATA_DIRS", "/var/lib/flatpak/exports/share:/usr/local/share:/usr/share"),
    ("XDG_CURRENT_DESKTOP", "Saule:Pantheon"),
    ("WAYLAND_DISPLAY", "wayland-0"),
    // Where the bridge listens for X11 apps (`x11_server.rs`).
    ("DISPLAY", ":0"),
    ("XDG_SESSION_TYPE", "wayland"),
    // X11 second, for an app that carries its own GTK or Qt without
    // Wayland: named Wayland alone, a Qt app like that ends at once.
    ("GDK_BACKEND", "wayland,x11"),
    ("QT_QPA_PLATFORM", "wayland;xcb"),
    ("QT_QPA_PLATFORMTHEME", "kde"),
    ("KDE_SESSION_VERSION", "6"),
    ("MOZ_ENABLE_WAYLAND", "1"),
    // SDL 3's variable. SDL 2's, SDL_VIDEODRIVER, is left alone: a game
    // carries an SDL of its own, many without Wayland, and those before
    // 2.0.22 take one name alone and end where they have no such driver.
    // Left alone they draw for X11, as on any other desktop.
    ("SDL_VIDEO_DRIVER", "wayland,x11"),
    // As the bridge tells the apps it starts (wayland/src/main.rs).
    ("SDL_JOYSTICK_DISABLE_UDEV", "1"),
    ("NO_AT_BRIDGE", "1"),
    ("GTK_A11Y", "none"),
];

/// Where an app finds the programs it starts by name. Ubuntu puts games
/// in a folder of their own (Steam, Lutris, the Dolphin emulator).
const PATH: &str = "/usr/local/bin:/bin:/usr/bin:/sbin:/usr/sbin:/usr/local/games:/usr/games";

/// Where the bridge says whether Linux apps draw on the graphics chip or
/// the processor (`wayland/src/gpu.rs`), in the person's runtime folder:
/// `NAME=VALUE` lines, of these names only.
const BRIDGE_DRAWING: &str = "saule-wayland.env";
const DRAWING_NAMES: [&str; 3] = [
    "GSK_RENDERER",
    "WEBKIT_SKIA_ENABLE_CPU_RENDERING",
    "WEBKIT_DMABUF_RENDERER_FORCE_SHM",
];

/// What the bridge said apps are to be told about drawing, from `text`:
/// the names it may set, each once.
fn drawing(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines().take(DRAWING_NAMES.len()) {
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        let plain = value.len() <= 16 && value.chars().all(|c| c.is_ascii_alphanumeric());
        if DRAWING_NAMES.contains(&name) && plain && !out.iter().any(|(n, _)| n == name) {
            out.push((name.to_string(), value.to_string()));
        }
    }
    out
}

/// A bridge that ended sooner than this after it started failed: three
/// of those in a row, and it is not started again.
const BRIDGE_QUICK: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Default)]
struct Bridge {
    wanted: bool,
    pid: Option<libc::pid_t>,
    started: Option<std::time::Instant>,
    quick_fails: u32,
    /// What it was asked to be started with (`e:` fields).
    rest: Vec<String>,
}

/// The longest request read. A file's path and a few settings fit in far
/// less.
const LONGEST: u64 = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Stands {
    Running,
    Ended(i32),
    Refused(String),
}

struct App {
    id: String,
    pid: libc::pid_t,
    stands: Stands,
}

struct State {
    /// The person's account, as it is called on this machine.
    person: String,
    /// `saule.env.NAME=value` from the kernel's command line: the apps'
    /// too.
    env: Vec<(String, String)>,
    apps: Vec<App>,
    /// Where what the apps print goes: the session's own pipe, while there
    /// is a session.
    output: Option<fs::File>,
    /// The session's group, which may look in the person's Pictures.
    session_gid: Option<libc::gid_t>,
    bridge: Bridge,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Take requests from now on. `person` is the account apps run as, `env`
/// what the kernel's command line set for every program.
pub fn start(person: &str, env: &[(String, String)]) {
    let requests = requests();
    if let Err(error) = fs::create_dir_all(&requests) {
        log::warn(&format!("apps can't be started: {FOLDER}: {error}"));
        return;
    }
    for (folder, mode) in [
        (Path::new("/run/saule"), 0o755),
        (Path::new(FOLDER), 0o755),
        (requests.as_path(), 0o700),
    ] {
        let _ = account::chmod(folder, mode);
    }
    if let Ok(mut state) = STATE.lock() {
        *state = Some(State {
            person: person.to_string(),
            env: env.to_vec(),
            apps: Vec::new(),
            output: None,
            session_gid: None,
            bridge: Bridge::default(),
        });
    }
    say();

    let spawned = std::thread::Builder::new()
        .name("launcher".into())
        .spawn(serve);
    if let Err(error) = spawned {
        log::warn(&format!("apps can't be started: {error}"));
    }
}

fn requests() -> PathBuf {
    Path::new(FOLDER).join("requests")
}

/// A session starts as `account`: the requests are its to make, the
/// services folder its to publish in, and what apps print goes to
/// `output`, its own pipe (a descriptor of init's own, taken over here).
pub fn session_started(account: &Account, output: Option<libc::c_int>) {
    let requests = requests();
    // What a session before it left unasked is not this one's.
    for entry in fs::read_dir(&requests).into_iter().flatten().flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let _ = account::chown(&requests, account.uid, account.gid);

    let person = with(|state| {
        // SAFETY: the descriptor is init's own, handed over for good.
        state.output = output.map(|fd| unsafe { fs::File::from_raw_fd(fd) });
        state.session_gid = Some(account.gid);
        Account::find(&state.person)
    })
    .flatten();

    // The services: published by the session, connected to by the person.
    let services = Path::new(SERVICES);
    let _ = fs::create_dir_all(services);
    for entry in fs::read_dir(services).into_iter().flatten().flatten() {
        let _ = fs::remove_file(entry.path());
    }
    let group = person.as_ref().map_or(account.gid, |person| person.gid);
    let _ = account::chown(services, account.uid, group);
    let _ = account::chmod(services, 0o750);
}

/// The session has ended: so do the apps it asked for, and nothing more
/// is written where it wrote.
pub fn session_ended() {
    let running: Vec<libc::pid_t> = with(|state| {
        state.output = None;
        let running = state
            .apps
            .iter()
            .filter(|app| app.stands == Stands::Running)
            .map(|app| app.pid)
            .collect();
        state.apps.clear();
        // And the bridge, which the next session asks for again.
        let mut running: Vec<libc::pid_t> = running;
        running.extend(state.bridge.pid.take());
        state.bridge.wanted = false;
        running
    })
    .unwrap_or_default();
    for pid in running {
        // SAFETY: a signal to a process init started and has not reaped,
        // so the number is still its.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    say();
}

/// Init's main loop reaped process `pid`, which ended with `status` (as
/// `waitpid` gives it). Most are not apps: those are ignored.
pub fn reaped(pid: libc::pid_t, status: libc::c_int) {
    let code = ended_with(status);
    if bridge_ended(pid, code) {
        return;
    }
    let ours = with(|state| {
        let app = state
            .apps
            .iter_mut()
            .find(|app| app.pid == pid && app.stands == Stands::Running);
        match app {
            Some(app) => {
                app.stands = Stands::Ended(code);
                true
            }
            None => false,
        }
    });
    if ours == Some(true) {
        say();
    }
}

/// How a process ended, from the status `waitpid` gave: the number it
/// exited with, or, ended by a signal, that signal's number below zero
/// (-15 asked to end, -9 killed, -11 a crash). The session tells one
/// that was asked to end from one that failed by it.
fn ended_with(status: libc::c_int) -> i32 {
    if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else if libc::WIFSIGNALED(status) {
        -libc::WTERMSIG(status)
    } else {
        -1
    }
}

/// `ended_with`'s number in words: "exit 1", "signal 11, a crash".
fn how_it_ended(code: i32) -> String {
    match code {
        0.. => format!("exit {code}"),
        -11 | -6 | -4 | -7 | -8 => format!("signal {}, a crash", -code),
        -9 => "signal 9, killed".to_string(),
        _ => format!("signal {}", -code),
    }
}

/// Run `f` on the state, when there is one.
fn with<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    let mut state = STATE.lock().ok()?;
    state.as_mut().map(f)
}

/// Act on every request, as it comes, for as long as the machine runs.
fn serve() {
    // Signals are for the main thread: its `waitpid` must be the one they
    // interrupt (see `power.rs`).
    // SAFETY: a full set, applied to this thread only.
    unsafe {
        let mut all: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
    }

    let folder = requests();
    let watch = watch(&[folder.as_path(), Path::new(SERVICES)]);
    let mut buffer = [0u8; 4096];
    loop {
        open_services();
        for request in take(&folder) {
            act(&request);
        }
        match &watch {
            // Blocks until something is dropped in a folder. What the
            // events say is not looked at: the folders are.
            // SAFETY: reads into a buffer of that length.
            Some(file) => unsafe {
                libc::read(file.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len());
            },
            None => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
}

/// Be told when something is put in one of `folders`, or changed there.
/// The services folder is made here if it isn't there yet, so that it can
/// be watched from the start.
fn watch(folders: &[&Path]) -> Option<fs::File> {
    // SAFETY: plain system calls; the paths are NUL-terminated.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let file = fs::File::from_raw_fd(fd);
        let events = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_ATTRIB;
        for folder in folders {
            let _ = fs::create_dir_all(folder);
            let path = CString::new(folder.as_os_str().as_encoded_bytes()).ok()?;
            if libc::inotify_add_watch(fd, path.as_ptr(), events) < 0 {
                return None;
            }
        }
        Some(file)
    }
}

/// Let the person's account connect to the session's services.
///
/// Saule publishes a service as a socket only its owner may connect to,
/// in a folder only its owner may enter: right where everything is one
/// account's. Here the display server is one account and its apps
/// another, and who may reach it is init's to say. The folder is the
/// session's to write and the person's group's to look in
/// ([`session_started`]); each socket made there is given to that group
/// too, as it appears. The person's apps can then connect, and still not
/// publish: a service there is the window manager's, and nothing else's.
fn open_services() {
    let Some(Some(person)) = with(|state| Account::find(&state.person)) else {
        return;
    };
    for entry in fs::read_dir(SERVICES).into_iter().flatten().flatten() {
        let path = entry.path();
        let _ = open_to(&path, person.gid);
    }
}

/// Let `gid` connect to the socket at `path`. The folder is the session's,
/// which could put a link in its place between a look and a change: both
/// are made to the one file opened, which is a socket or left alone.
fn open_to(path: &Path, gid: libc::gid_t) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileTypeExt;
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())?;
    // Not by `OpenOptions`, which takes O_PATH out: musl counts it among
    // the ways to open a file.
    // SAFETY: a NUL-terminated path that outlives the call.
    let fd = unsafe { libc::open(name.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: just opened, and used nowhere else.
    let socket = unsafe { fs::File::from_raw_fd(fd) };
    let now = socket.metadata()?;
    if !now.file_type().is_socket() {
        return Ok(());
    }
    // A socket can't be opened to be changed: by its name in /proc, which
    // is this very file whatever `path` has come to be.
    let itself = PathBuf::from(format!("/proc/self/fd/{}", socket.as_raw_fd()));
    if now.gid() != gid {
        std::os::unix::fs::chown(&itself, None, Some(gid))?;
    }
    if now.mode() & 0o777 != 0o660 {
        account::chmod(&itself, 0o660)?;
    }
    Ok(())
}

/// Every request waiting in `folder`, oldest first, each removed as it is
/// read. A file still being written (`.part`, renamed when whole) is left.
fn take(folder: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut waiting: Vec<_> = entries
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().ends_with(".part"))
        .map(|entry| {
            let made = entry.metadata().and_then(|m| m.modified()).ok();
            (made, entry.path())
        })
        .collect();
    waiting.sort();

    let mut requests = Vec::new();
    for (_, path) in waiting {
        use std::io::Read;
        let mut text = String::new();
        if let Ok(file) = fs::File::open(&path) {
            let _ = file.take(LONGEST).read_to_string(&mut text);
        }
        let _ = fs::remove_file(&path);
        if let Some(line) = text.lines().next().filter(|line| !line.is_empty()) {
            requests.push(line.to_string());
        }
    }
    requests
}

/// A request's fields: set apart by tabs, with a tab, a new line or a
/// backslash inside one written `\t`, `\n`, `\\`.
fn fields(line: &str) -> Vec<String> {
    line.split('\t')
        .map(|field| {
            let mut out = String::with_capacity(field.len());
            let mut chars = field.chars();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('t') => out.push('\t'),
                    Some('n') => out.push('\n'),
                    Some(other) => out.push(other),
                    None => {}
                }
            }
            out
        })
        .collect()
}

/// Whether `text` is a link: a scheme, a colon and what is meant for the
/// app, no line ends or the like in it. Nothing an app could take for one
/// of its options.
fn is_link(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        && !rest.is_empty()
        && text.len() <= 32 * 1024
        && !text.contains(char::is_control)
}

/// Whether `text` is the whole path of a file, for an app that opens
/// files: from its first `/`, so nothing an app could take for one of its
/// options either.
fn is_path(text: &str) -> bool {
    text.starts_with('/') && text.len() <= 4096 && !text.contains(char::is_control)
}

/// A field as it is written in the answer: the other way.
fn written(field: &str) -> String {
    field
        .replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
}

fn act(request: &str) {
    let fields = fields(request);
    let word = fields.first().map(String::as_str).unwrap_or("");
    match (word, fields.get(1)) {
        ("launch", Some(id)) => {
            let program = fields.get(2).cloned().unwrap_or_default();
            let stands = match launch(&program, &fields[fields.len().min(3)..]) {
                Ok(pid) => {
                    log::info(&format!("app {program} started as process {pid}"));
                    if program == WEB && !crate::storage::mounted() {
                        // Its engine is on the stick, to be installed
                        // (saule-system's `engine.rs`).
                        let _ = fs::write(ASK_ENGINE, "engine\n");
                    }
                    (pid, Stands::Running)
                }
                Err(reason) => {
                    log::warn(&format!("app {program} not started: {reason}"));
                    (0, Stands::Refused(reason))
                }
            };
            with(|state| {
                state.apps.retain(|app| &app.id != id);
                state.apps.push(App {
                    id: id.clone(),
                    pid: stands.0,
                    stands: stands.1,
                });
            });
            say();
        }
        ("search", _) => {
            let running = with(|state| {
                state
                    .apps
                    .iter()
                    .any(|app| app.id == "search" && app.stands == Stands::Running)
            });
            if running == Some(true) {
                return;
            }
            let stands = match spawn(Path::new(SEARCH), &[], standing::APP, "part.search") {
                Ok(pid) => {
                    log::info(&format!("the search agent started as process {pid}"));
                    (pid, Stands::Running)
                }
                Err(reason) => {
                    log::warn(&format!("the search agent did not start: {reason}"));
                    (0, Stands::Refused(reason))
                }
            };
            with(|state| {
                state.apps.retain(|app| app.id != "search");
                state.apps.push(App {
                    id: String::from("search"),
                    pid: stands.0,
                    stands: stands.1,
                });
            });
            say();
        }
        ("kill", Some(pid)) => {
            let Ok(pid) = pid.parse::<libc::pid_t>() else {
                return;
            };
            let ours = with(|state| {
                state
                    .apps
                    .iter()
                    .any(|app| app.pid == pid && app.stands == Stands::Running)
            });
            if ours == Some(true) {
                // SAFETY: a signal to a child init has not reaped yet.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        ("forget", Some(id)) => {
            with(|state| {
                state
                    .apps
                    .retain(|app| &app.id != id || app.stands == Stands::Running)
            });
            say();
        }
        ("linux-app", Some(id)) => {
            // A desktop entry's name, and nothing else: the bridge looks
            // it up among the apps there are, as the person.
            let plain = !id.is_empty()
                && id.len() <= 128
                && !id.starts_with(['.', '-'])
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            // A bridge that had stopped (it kept ending, as when memory ran
            // out and it was killed) is started again for an app asked for:
            // the app is what the person wants now.
            let (running, wanted) = with(|state| (state.bridge.pid.is_some(), state.bridge.wanted)).unwrap_or((false, false));
            if plain && !running && wanted {
                log::info("Linux apps: the bridge started again for an app asked for");
                with(|state| state.bridge.quick_fails = 0);
                start_bridge();
            }
            let running = with(|state| state.bridge.pid.is_some()) == Some(true);
            if !plain || !running {
                log::warn("Linux apps: an app asked for while the bridge is not running, or by no plain name");
                return;
            }
            let mut rest = vec![String::from("a:--open"), format!("a:{id}")];
            // What the link holds may sign the person in: never logged.
            match fields.get(2) {
                Some(link) if is_link(link) || is_path(link) => rest.push(format!("a:{link}")),
                Some(_) => {
                    log::warn(&format!("Linux apps: {id} not opened: what it is to open is no link"));
                    return;
                }
                None => {}
            }
            if let Err(reason) = spawn(Path::new(BRIDGE), &rest, standing::LINUX_APPS, BRIDGE_ID) {
                log::warn(&format!("Linux apps: {id} not opened: {reason}"));
            }
        }
        ("linux-media", Some(bus)) => {
            // A Linux app's play, pause, next or previous, pressed in the
            // window manager's Now Playing: the bridge's own program sends
            // it on the person's session bus (`wayland/src/media.rs`).
            let button = fields.get(2).cloned().unwrap_or_default();
            let player = bus.starts_with("org.mpris.MediaPlayer2.")
                && bus.len() <= 255
                && bus.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            let known = ["playpause", "play", "pause", "next", "previous"].contains(&button.as_str());
            let running = with(|state| state.bridge.pid.is_some()) == Some(true);
            if !player || !known || !running {
                return;
            }
            let rest = [String::from("a:--media"), format!("a:{bus}"), format!("a:{button}")];
            if let Err(reason) = spawn(Path::new(BRIDGE), &rest, standing::LINUX_APPS, BRIDGE_ID) {
                log::warn(&format!("Linux apps: {button} not sent to {bus}: {reason}"));
            }
        }
        ("linux-apps", Some(on)) => {
            let rest: Vec<String> = fields.iter().skip(2).cloned().collect();
            let on = on == "on";
            let stop = with(|state| {
                state.bridge.wanted = on;
                state.bridge.rest = rest;
                state.bridge.quick_fails = 0;
                if on {
                    None
                } else {
                    state.bridge.pid.take()
                }
            })
            .flatten();
            if let Some(pid) = stop {
                // SAFETY: a signal to a child init has not reaped yet.
                unsafe {
                    libc::kill(pid, libc::SIGTERM);
                }
                log::info("Linux apps: the bridge is stopped");
            }
            if on {
                start_bridge();
            }
        }
        _ => log::warn("an unknown request to start an app"),
    }
}

/// Start the bridge, if it is wanted and not running.
fn start_bridge() {
    let Some(rest) = with(|state| {
        (state.bridge.wanted && state.bridge.pid.is_none()).then(|| state.bridge.rest.clone())
    })
    .flatten() else {
        return;
    };
    if !Path::new(BRIDGE).exists() {
        log::warn("Linux apps: there is no bridge on this system");
        return;
    }
    // By which it has the apps it starts told apart. Without one they start
    // all the same, as parts of the bridge.
    let line = apart::line_for()
        .map_err(|error| log::warn(&format!("Linux apps are not told apart: {error}")))
        .ok();
    match spawn_with(Path::new(BRIDGE), &rest, standing::LINUX_APPS, BRIDGE_ID, line) {
        Ok(pid) => {
            log::info(&format!("Linux apps: the bridge started as process {pid}"));
            // Settings finds it among the session's services: a link there
            // to the socket it makes in the person's own folder.
            if let Some(Some(person)) = with(|state| Account::find(&state.person)) {
                let link = Path::new(SERVICES).join("saule.wayland");
                let _ = fs::remove_file(&link);
                let _ = std::os::unix::fs::symlink(
                    person.runtime_dir().join("saule-wayland.sock"),
                    &link,
                );
            }
            with(|state| {
                state.bridge.pid = Some(pid);
                state.bridge.started = Some(std::time::Instant::now());
            });
        }
        Err(reason) => log::warn(&format!("Linux apps: the bridge did not start: {reason}")),
    }
}

/// Whether `pid` was the bridge, which ended with `code` (`ended_with`);
/// if it was, and is still wanted, it is started again, unless it keeps
/// failing. How it ended is logged, for a report to say why.
fn bridge_ended(pid: libc::pid_t, code: i32) -> bool {
    let again = with(|state| {
        let bridge = &mut state.bridge;
        if bridge.pid != Some(pid) {
            return None;
        }
        bridge.pid = None;
        let quick = bridge.started.is_some_and(|at| at.elapsed() < BRIDGE_QUICK);
        bridge.quick_fails = if quick { bridge.quick_fails + 1 } else { 0 };
        Some(bridge.wanted && bridge.quick_fails < 3)
    })
    .flatten();
    match again {
        None => false,
        Some(true) => {
            log::warn(&format!(
                "Linux apps: the bridge ended ({}); starting it again",
                how_it_ended(code)
            ));
            start_bridge();
            true
        }
        Some(false) => {
            log::warn(&format!(
                "Linux apps: the bridge keeps ending ({}); it is not started again",
                how_it_ended(code)
            ));
            true
        }
    }
}

/// The installed app at `asked`, as the file it is: `None` when it is not
/// a program in [`APPS`], through whatever links.
fn installed(asked: &str, apps: &Path) -> Option<PathBuf> {
    let program = fs::canonicalize(asked).ok()?;
    let apps = fs::canonicalize(apps).ok()?;
    (program.parent() == Some(apps.as_path()) && program.is_file()).then_some(program)
}

/// Start the app `asked` as the person, with what `rest` of the request
/// says: `a:` an argument, `e:` a setting of its environment.
fn launch(asked: &str, rest: &[String]) -> Result<libc::pid_t, String> {
    let program = installed(asked, Path::new(APPS))
        .ok_or_else(|| format!("{asked} is not an installed app"))?;
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    spawn(&program, rest, standing::APP, &format!("saule.{}", apart::plain(&name)))
}

/// Start `program` as the person (an app, or the bridge), at `standing`,
/// in a group of its own as `id` (`apart.rs`).
fn spawn(program: &Path, rest: &[String], standing: Standing, id: &str) -> Result<libc::pid_t, String> {
    spawn_with(program, rest, standing, id, None)
}

/// [`spawn`], with a `line` to init for the program to have (the bridge).
fn spawn_with(
    program: &Path,
    rest: &[String],
    standing: Standing,
    id: &str,
    line: Option<OwnedFd>,
) -> Result<libc::pid_t, String> {
    let (person, env, output, session_gid) = with(|state| {
        let output = state.output.as_ref().and_then(|file| file.try_clone().ok());
        (
            Account::find(&state.person),
            state.env.clone(),
            output,
            state.session_gid,
        )
    })
    .ok_or("no launcher")?;
    let person = person.ok_or("the person has no account")?;
    person.prepare().map_err(|error| error.to_string())?;
    let home = person::home_of(&person, session_gid);
    // Started from the stick, the home is in memory, made just now: the
    // settings it starts with, as an installed system's has at its start.
    if !crate::storage::mounted() {
        crate::software::seed_home_once(&person, &home);
    }
    // Before its first instruction: the sockets it will connect to.
    open_services();

    let mut command = Command::new(program);
    command
        .current_dir(&home)
        .env_clear()
        .env("PATH", PATH)
        .env("HOME", &home)
        .env("USER", &person.name)
        .env("LOGNAME", &person.name)
        .env("SHELL", crate::software::shell())
        .env("TERM", "linux")
        .env("LANG", "C.UTF-8")
        .env("XDG_RUNTIME_DIR", person.runtime_dir())
        .env("SAULE_SERVICES_DIR", SERVICES)
        .stdin(Stdio::null());
    if Path::new(disk::SAULE_HOME).is_dir() {
        command.env("SAULE_HOME", disk::SAULE_HOME);
    }
    if Path::new(disk::GL_DIR).is_dir() {
        command.env("SHINE_GL_DIR", disk::GL_DIR);
    }
    if storage::mounted() {
        command.env("SAULE_DATA", storage::MOUNT);
    }
    if let Some(zone) = system::zone() {
        command.env("TZ", zone);
    }
    // With the home on the disk, caches are beside it, but for Saule apps'
    // unpacked libraries: see `person::caches`.
    if home != person.home && person.home.is_dir() {
        let caches = person::caches(&home, &person.home, person.uid, person.gid);
        command.env(
            "XDG_CACHE_HOME",
            caches.unwrap_or_else(|| person.home.join(".cache")),
        );
    }
    // The bridge running: where Linux apps' windows go, for what is
    // started from this app (a terminal's shell, its commands).
    if with(|state| state.bridge.pid.is_some()) == Some(true) {
        command.envs(BRIDGE_ENV);
        // On the chip or the processor, as the bridge decided for this
        // computer. The folder is the person's: any app could have put
        // something else there.
        let said = account::read_small(&person.runtime_dir().join(BRIDGE_DRAWING), 4096)
            .unwrap_or_default();
        command.envs(drawing(&said));
        // And its session bus (`wayland/src/main.rs`).
        command.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", person.runtime_dir().join("bus").display()),
        );
    }
    command.envs(env.iter().map(|(name, value)| (name, value)));
    for field in rest {
        if let Some(argument) = field.strip_prefix("a:") {
            command.arg(argument);
        } else if let Some((name, value)) = field
            .strip_prefix("e:")
            .and_then(|pair| pair.split_once('='))
        {
            if asked_for(name) {
                command.env(name, value);
            }
        }
    }
    match &output {
        Some(output) => {
            if let (Ok(out), Ok(err)) = (output.try_clone(), output.try_clone()) {
                command.stdout(out).stderr(err);
            }
        }
        None => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }

    // The sound library's own settings, without the person's, which can have
    // it load a library from anywhere.
    if apart::MANAGERS.contains(&id) && Path::new(ALSA_SYSTEM).is_file() {
        command.env("ALSA_CONFIG_PATH", ALSA_SYSTEM);
    }
    if let Some(line) = &line {
        command.env(apart::LINE, line.as_raw_fd().to_string());
    }
    // Kept until the program runs, which is when `spawn` below returns.
    let group = apart::group(id);
    let procs = group.as_ref().map(|group| group.procs.clone());

    let switch = Switch::for_person(&person, standing);
    // SAFETY: only async-signal-safe calls, on what was made before the
    // fork.
    unsafe {
        command.pre_exec(move || {
            // A session of its own: nothing typed at init's terminal is a
            // signal to it. And this thread's blocked signals are not the
            // app's to inherit.
            libc::setsid();
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            if let Some(line) = &line {
                libc::fcntl(line.as_raw_fd(), libc::F_SETFD, 0);
            }
            // While still root, whose the groups are.
            if let Some(procs) = &procs {
                groups::join(procs);
            }
            switch.apply()
        });
    }
    let child = crate::children::spawn(&mut command).map_err(|error| error.to_string())?;
    Ok(child.id() as libc::pid_t)
}

/// Whether the session may set `name` for an app: what Saule and Shine
/// read, not who the app is or where it looks for programs and libraries.
fn asked_for(name: &str) -> bool {
    (name.starts_with("SAULE_") || name.starts_with("SHINE_")) && name != "SAULE_SERVICES_DIR"
}

/// Write how the apps stand, beside and renamed over, so a reader never
/// sees half.
fn say() {
    let text = with(|state| {
        let mut text = String::new();
        for app in &state.apps {
            let stands = match &app.stands {
                Stands::Running => "running".to_string(),
                Stands::Ended(code) => format!("ended\t{code}"),
                Stands::Refused(reason) => format!("refused\t{}", written(reason)),
            };
            text.push_str(&format!("{}\t{}\t{stands}\n", written(&app.id), app.pid));
        }
        text
    })
    .unwrap_or_default();
    let path = Path::new(FOLDER).join("apps");
    let part = Path::new(FOLDER).join(".apps.part");
    if fs::write(&part, text).is_ok() {
        let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
        let _ = fs::rename(&part, &path);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_service_is_opened_to_the_person_and_nothing_else_is_touched() {
        let folder = std::env::temp_dir().join(format!("saule-open-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        // SAFETY: a plain system call.
        let gid = unsafe { libc::getgid() };
        let socket = folder.join("saule.wm");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        account::chmod(&socket, 0o600).unwrap();
        let kept = folder.join("kept");
        fs::write(&kept, "x").unwrap();
        account::chmod(&kept, 0o600).unwrap();
        std::os::unix::fs::symlink(&kept, folder.join("link")).unwrap();
        for name in ["saule.wm", "kept", "link"] {
            let _ = open_to(&folder.join(name), gid);
        }
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&socket), 0o660);
        assert_eq!(mode(&kept), 0o600);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_game_starts_by_its_name() {
        assert!(PATH.split(':').any(|folder| folder == "/usr/games"));
    }

    /// An app opened from the Terminal is told what one opened from search is.
    #[test]
    fn the_bridge_tells_its_apps_the_same() {
        let bridge = include_str!("../../wayland/src/main.rs");
        for (name, value) in BRIDGE_ENV {
            // Where the bridge itself is, which it learns as it starts.
            let own = ["WAYLAND_DISPLAY", "DISPLAY"].contains(&name);
            assert!(own || bridge.contains(&format!("(\"{name}\", \"{value}\"),")), "{name}={value}");
        }
    }

    #[test]
    fn an_app_with_a_toolkit_of_its_own_may_draw_for_x11() {
        let told = |name: &str| BRIDGE_ENV.iter().find(|(n, _)| *n == name).map(|(_, value)| *value);
        assert_eq!(told("DISPLAY"), Some(":0"));
        assert_eq!(told("QT_QPA_PLATFORM"), Some("wayland;xcb"));
        assert_eq!(told("GDK_BACKEND"), Some("wayland,x11"));
        // SDL before 2.0.22 takes one name, and ends without that driver.
        assert_eq!(told("SDL_VIDEODRIVER"), None);
    }

    #[test]
    fn how_a_process_ended_is_said_in_words() {
        assert_eq!(super::how_it_ended(0), "exit 0");
        assert_eq!(super::how_it_ended(101), "exit 101");
        assert_eq!(super::how_it_ended(-11), "signal 11, a crash");
        assert_eq!(super::how_it_ended(-9), "signal 9, killed");
        assert_eq!(super::how_it_ended(-15), "signal 15");
    }

    #[test]
    fn only_the_drawing_names_the_bridge_may_set_are_taken() {
        let said = "GSK_RENDERER=cairo\nLD_PRELOAD=/tmp/x.so\nWEBKIT_SKIA_ENABLE_CPU_RENDERING=1\nGSK_RENDERER=gl";
        let got = super::drawing(said);
        assert_eq!(
            got,
            vec![
                ("GSK_RENDERER".to_string(), "cairo".to_string()),
                (
                    "WEBKIT_SKIA_ENABLE_CPU_RENDERING".to_string(),
                    "1".to_string()
                )
            ]
        );
        assert!(super::drawing("").is_empty());
        assert!(super::drawing("GSK_RENDERER=a b").is_empty());
    }

    use super::*;

    #[test]
    fn a_process_ended_by_a_signal_is_said_with_the_signals_number() {
        // What `waitpid` gives: the exit code in the second byte; the
        // signal's number in the lowest seven bits.
        assert_eq!(ended_with(0), 0);
        assert_eq!(ended_with(3 << 8), 3);
        assert_eq!(ended_with(libc::SIGTERM), -15);
        assert_eq!(ended_with(libc::SIGKILL), -9);
        assert_eq!(ended_with(libc::SIGSEGV), -11);
    }

    #[test]
    fn a_request_s_fields_are_set_apart_by_tabs_and_may_hold_one() {
        assert_eq!(
            fields("launch\t7\t/bin/apps/editor\ta:/home/ada/a\\tb.txt\te:SHINE_SCALE=1.5"),
            [
                "launch",
                "7",
                "/bin/apps/editor",
                "a:/home/ada/a\tb.txt",
                "e:SHINE_SCALE=1.5"
            ]
        );
        assert_eq!(fields("a\\\\b\\nc"), ["a\\b\nc"]);
        // And back, as an answer is written.
        for field in ["plain", "a\tb", "two\nlines", "back\\slash", ""] {
            assert_eq!(fields(&written(field)), [field]);
        }
    }

    #[test]
    fn an_app_is_given_a_link_and_nothing_else_to_open() {
        assert!(super::is_link("claude://login/google-auth?code=a%20b&c=1"));
        assert!(super::is_link("mailto:ada@example.com"));
        assert!(super::is_path("/data/home/ada/My film.mp4"));
        for not in ["film.mp4", "--fullscreen", "", "/a\nb"] {
            assert!(!super::is_path(not), "{not}");
        }
        for not in ["", "--no-sandbox", "/etc/passwd", "claude:", ":x", "-a:b", "a b:c", "claude://a\nb"] {
            assert!(!super::is_link(not), "{not}");
        }
    }

    #[test]
    fn only_an_installed_app_is_started() {
        let root = std::env::temp_dir().join(format!("saule-launcher-{}", std::process::id()));
        let apps = root.join("apps");
        fs::create_dir_all(apps.join("folder")).unwrap();
        fs::write(apps.join("editor"), "").unwrap();
        fs::write(root.join("elsewhere"), "").unwrap();
        std::os::unix::fs::symlink(root.join("elsewhere"), apps.join("link")).unwrap();

        let asked = |path: PathBuf| installed(&path.to_string_lossy(), &apps);
        assert!(asked(apps.join("editor")).is_some());
        // Not a path that leaves the folder, a link out of it, a folder,
        // or nothing at all.
        assert!(asked(apps.join("../elsewhere")).is_none());
        assert!(asked(apps.join("link")).is_none());
        assert!(asked(apps.join("folder")).is_none());
        assert!(asked(apps.join("missing")).is_none());
        assert!(asked(root.join("elsewhere")).is_none());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_session_sets_what_saule_reads_and_nothing_else() {
        assert!(asked_for("SHINE_SCALE"));
        assert!(asked_for("SAULE_WM_KEY"));
        assert!(!asked_for("PATH"));
        assert!(!asked_for("LD_PRELOAD"));
        assert!(!asked_for("HOME"));
        assert!(!asked_for("SAULE_SERVICES_DIR"));
    }
}

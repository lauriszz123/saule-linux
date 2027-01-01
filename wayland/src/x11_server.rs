//! Xwayland, there when an X11 app is.
//!
//! From its start the bridge listens where an X server would, so that an
//! X11 program started anywhere (from the Terminal too) finds one. The
//! first to come starts Xwayland, which is given what the bridge listens
//! at and answers it: most Linux apps never need it, and it takes some
//! 50 MB. It ends a while after the last X11 window and app, and whoever
//! comes next starts it again.
//!
//! Smithay starts Xwayland, as a display of its own number that no app is
//! told. The bridge's socket is handed over by coming between: the
//! `Xwayland` it finds first is this program by that name (`stand_in`),
//! which becomes the real one with one more argument.

use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_server::Client;
use smithay::xwayland::{X11Wm, XWayland, XWaylandEvent};

use crate::state::{Shell, State};

/// The X display apps are told (`DISPLAY`), from when it is listened at.
static DISPLAY: OnceLock<u32> = OnceLock::new();

/// Where X11 apps open their windows (":0"), where Xwayland is installed.
pub fn display() -> Option<String> {
    DISPLAY.get().map(|n| format!(":{n}"))
}

const X11_SOCKETS: &str = "/tmp/.X11-unix";

/// The variable that says which descriptor the bridge listened at.
const LISTENER: &str = "SAULE_X11_LISTENER";

/// How long Xwayland is kept with no X11 window: apps close one and open
/// the next, a launcher and its game. `SAULE_X11_IDLE` (seconds) for the
/// tests.
fn idle() -> Duration {
    static IDLE: OnceLock<Duration> = OnceLock::new();
    *IDLE.get_or_init(|| {
        let said = std::env::var("SAULE_X11_IDLE").ok().and_then(|text| text.parse().ok());
        Duration::from_secs(said.unwrap_or(60))
    })
}

/// Is Xwayland installed (the `xwayland` package).
pub fn installed() -> bool {
    crate::apps::found("Xwayland").is_some_and(|path| path.is_file())
}

/// This program started as `Xwayland`: the real one, answering at the
/// bridge's listener too. Returns only where that cannot be.
pub fn stand_in(args: &[String]) -> std::io::Error {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // The first is where this one is.
    let rest = std::env::join_paths(std::env::split_paths(&path).skip(1)).unwrap_or_default();
    let mut real = Command::new("Xwayland");
    real.args(args).env("PATH", rest).env_remove(LISTENER);
    if let Ok(fd) = std::env::var(LISTENER) {
        real.args(["-listenfd", &fd]);
    }
    real.exec()
}

/// Listening where X server `number` would, its lock taken as X servers do.
struct Listening {
    number: u32,
    listener: UnixListener,
}

impl Drop for Listening {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(socket_path(self.number));
        let _ = std::fs::remove_file(lock_path(self.number));
    }
}

fn lock_path(number: u32) -> PathBuf {
    format!("/tmp/.X{number}-lock").into()
}

fn socket_path(number: u32) -> PathBuf {
    Path::new(X11_SOCKETS).join(format!("X{number}"))
}

impl Listening {
    fn at(number: u32) -> Option<Listening> {
        use std::io::Write;
        let lock = lock_path(number);
        // Left by one that is gone.
        let owner = std::fs::read_to_string(&lock).ok().and_then(|text| text.trim().parse::<i32>().ok());
        // SAFETY: signal 0 asks only whether the process is there.
        if owner.is_some_and(|pid| unsafe { libc::kill(pid, 0) } != 0 && pid > 0) {
            let _ = std::fs::remove_file(&lock);
        }
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).ok()?;
        let _ = writeln!(file, "{:>10}", std::process::id());
        let _ = std::fs::remove_file(socket_path(number));
        match UnixListener::bind(socket_path(number)) {
            Ok(listener) => Some(Listening { number, listener }),
            Err(_) => {
                let _ = std::fs::remove_file(&lock);
                None
            }
        }
    }
}

/// Where Xwayland is: waited for, running, or not to be had.
#[derive(Default)]
pub struct Server {
    listening: Option<Listening>,
    running: Option<smithay::reexports::calloop::RegistrationToken>,
    /// Since when it has had no window.
    idle: Option<Instant>,
    /// The Wayland client one that has ended was: its connection is closed
    /// only once clients are looked at, and until then it stays.
    pub gone: Option<Client>,
}

impl Server {
    /// Listen for the first X11 app, where Xwayland is installed: asked as
    /// the bridge starts and with each app opened, as it may be by then.
    pub fn listen(&mut self) {
        if self.listening.is_some() || !installed() {
            return;
        }
        // Where X's sockets are (and Flatpak looks for them, to give a
        // sandboxed app its display): open to all, as /tmp is.
        if let Err(e) = crate::x11::sockets_folder(Path::new(X11_SOCKETS)) {
            eprintln!("saule-wayland: X11 apps have no folder for X's sockets: {e}");
            return;
        }
        self.listening = (0..33).find_map(Listening::at);
        match &self.listening {
            Some(at) => {
                let _ = DISPLAY.set(at.number);
                eprintln!("saule-wayland: X11 apps open at :{} (Xwayland)", at.number);
            }
            None => eprintln!("saule-wayland: X11 apps have no display: none is free"),
        }
    }

    /// What the first X11 app comes by, while there is no Xwayland.
    pub fn fd(&self) -> Option<i32> {
        self.listening.as_ref().filter(|_| self.running.is_none()).map(|at| at.listener.as_raw_fd())
    }
}

/// Has anyone come to `fd`.
fn came(fd: i32) -> bool {
    let mut fd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: one pollfd over a descriptor held open.
    unsafe { libc::poll(&mut fd, 1, 0) > 0 }
}

/// Start Xwayland if somebody came. `drawing`: what apps are told of where
/// they draw (`gpu.rs`), told Xwayland too.
pub fn start_due(state: &mut State, handle: &LoopHandle<'static, State>, drawing: &[(&str, &str)]) {
    let Some(fd) = state.server.fd().filter(|fd| came(*fd)) else {
        return;
    };
    if let Err(e) = start(state, handle, drawing, fd) {
        eprintln!("saule-wayland: Xwayland could not be started: {e}");
        // Who came is turned away, and not come back for at once for ever.
        state.server.listening = None;
    }
}

fn start(
    state: &mut State,
    handle: &LoopHandle<'static, State>,
    drawing: &[(&str, &str)],
    fd: i32,
) -> Result<(), String> {
    let said = |e: std::io::Error| e.to_string();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("no folder to run from")?;
    let folder = Path::new(&runtime).join("saule-xwayland");
    let own = folder.join("Xwayland");
    std::fs::create_dir_all(&folder).map_err(said)?;
    let _ = std::fs::remove_file(&own);
    std::os::unix::fs::symlink(std::env::current_exe().map_err(said)?, &own).map_err(said)?;
    let mut path = folder.into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());

    // SAFETY: plain system calls on a descriptor held open: the child is to
    // have it, and no other (below).
    unsafe { libc::fcntl(fd, libc::F_SETFD, 0) };
    let mut env: Vec<(String, std::ffi::OsString)> =
        drawing.iter().map(|(k, v)| (k.to_string(), v.into())).collect();
    env.push(("PATH".into(), path));
    env.push((LISTENER.into(), fd.to_string().into()));
    let spawned = XWayland::spawn(&state.dh, None, env, true, Stdio::null(), Stdio::inherit(), |_| ());
    // SAFETY: as above.
    unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    let (xwayland, client) = spawned.map_err(said)?;

    // It asks how large the screen is as it starts, and is to have it in
    // pixels (`State::tell_output`).
    state.x11.started(client.clone(), state.scale);
    let events = handle.clone();
    let inserted = handle.insert_source(xwayland, move |event, _, state: &mut State| match event {
        XWaylandEvent::Ready { x11_socket, .. } => {
            state.x11.counts_in(1.0);
            match X11Wm::start_wm(events.clone(), x11_socket, client.clone()) {
                Ok(wm) => {
                    state.x11.ready(wm, state.scale, &state.looks.look);
                    state.server.idle = None;
                    // What was copied before X11 apps could be told.
                    state.x11_copy_gone();
                    eprintln!("saule-wayland: Xwayland started");
                }
                Err(e) => eprintln!("saule-wayland: X11 apps have no window manager: {e}"),
            }
        }
        XWaylandEvent::Error => eprintln!("saule-wayland: Xwayland ended as it started"),
    });
    state.server.running = Some(inserted.map_err(|e| e.to_string())?);
    Ok(())
}

impl Server {
    /// How long until it is seen whether Xwayland is still of use.
    pub fn idle_wait(&self) -> Option<Duration> {
        self.idle.map(|since| idle().saturating_sub(since.elapsed()))
    }
}

impl State {
    /// Xwayland ended once no X11 window has been there for a while, nor an
    /// app without one: some are only an item in the bar.
    pub fn x11_idle_due(&mut self, handle: &LoopHandle<'static, State>) {
        let used = self.windows.iter().any(|w| matches!(w.toplevel, Shell::X11(_)));
        if used || self.server.running.is_none() {
            self.server.idle = None;
        } else if self.server.idle.get_or_insert_with(Instant::now).elapsed() >= idle() {
            self.server.idle = None;
            // With its window manager gone, and nobody else there, it ends.
            if !self.x11.used() {
                self.x11_ended(handle);
            }
        }
    }

    /// Xwayland is gone, by itself or not: its windows with it.
    pub(crate) fn x11_ended(&mut self, handle: &LoopHandle<'static, State>) {
        let shown = |w: &crate::state::Window| matches!(w.toplevel, Shell::X11(_));
        while let Some(at) = self.windows.iter().position(shown) {
            self.close_window(at);
        }
        self.server.gone = std::mem::take(&mut self.x11).client;
        if let Some(running) = self.server.running.take() {
            handle.remove(running);
        }
        eprintln!("saule-wayland: Xwayland ended");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_that_is_taken_is_not_listened_at() {
        let _ = std::fs::create_dir_all(X11_SOCKETS);
        let number = 70 + std::process::id() % 20;
        let Some(first) = Listening::at(number) else {
            return;
        };
        assert!(Listening::at(number).is_none());
        assert!(!came(first.listener.as_raw_fd()));
        let _app = std::os::unix::net::UnixStream::connect(socket_path(number)).unwrap();
        assert!(came(first.listener.as_raw_fd()));
        drop(first);
        assert!(!socket_path(number).exists() && !lock_path(number).exists());
        // One that is gone without a word.
        std::fs::write(lock_path(number), "  99999999\n").unwrap();
        assert!(Listening::at(number).is_some());
    }
}

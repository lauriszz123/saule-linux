//! Sound for Linux apps that play through PulseAudio (saule-linux#118).
//!
//! The system plays sound through ALSA alone: programs play into the
//! default device, mixed, and saule-system forwards it to the output
//! chosen (`../../system/src/sound.rs`). Many Linux apps cannot: a Flatpak
//! app's sandbox has no sound devices, only a PulseAudio server's socket
//! (`$XDG_RUNTIME_DIR/pulse/native`); Mozilla's Firefox plays through
//! PulseAudio or not at all; Audacity finds no device whatever where no
//! server answers. So there is a server for them, playing into that same
//! default device, where the output chosen, Bluetooth and the volume all
//! apply as for any other program.
//!
//! It runs only while it is used. The apps' socket is this program's, open
//! from the start ([`listen`]), and each app that connects is carried on to
//! the server's own (`sound_gate.rs`, where it is asked about before it
//! records). The first has the server started, which is handed its socket
//! as systemd would hand it (`LISTEN_FDS`) and takes the app that waits
//! there. It leaves by itself
//! once nobody has been connected for a minute; the socket stays, and the
//! next app to connect starts it again. That goes for an app already open
//! as well: Epic Games' launcher, which plays nothing until its first
//! video, was silent when the socket left with the server, as a sandbox
//! keeps the one it was given.
//!
//! Until then it costs a thread asleep.

use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SERVER: &str = "/usr/bin/pulseaudio";
/// How long the server stays with nobody connected, in seconds.
const IDLE: u32 = 60;
/// A server that left sooner than this never served.
const SERVED: Duration = Duration::from_secs(1);

/// Whether the socket is listened on already.
static LISTENING: AtomicBool = AtomicBool::new(false);

/// The server's socket, where every app and the sandbox look for it.
fn socket() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(Path::new(&runtime).join("pulse/native"))
}

/// What the server is started with: no configuration of its own, the
/// socket, the system's default ALSA device to play into and to record
/// from (the microphone), each let go of after a few seconds unused so
/// that other programs may open the card; and going on where there is
/// no microphone (`--fail=no`), rather than leaving apps silent.
pub fn arguments(socket: &Path) -> Vec<String> {
    vec![
        "--daemonize=no".into(),
        format!("--exit-idle-time={IDLE}"),
        "--use-pid-file=no".into(),
        "--realtime=no".into(),
        "--high-priority=no".into(),
        // All sound by the socket, past `sound_gate.rs`; and no app has the
        // server load anything or end.
        "--disable-shm=yes".into(),
        "--disallow-module-loading=yes".into(),
        "--disallow-exit=yes".into(),
        "--log-target=stderr".into(),
        "--log-level=warning".into(),
        "-n".into(),
        // Flatpak hands the sandbox the socket and not the server's
        // cookie; the socket's folder is the person's own (0700).
        // It takes the socket it is handed only where that is at the
        // place it was told.
        format!("--load=module-native-protocol-unix auth-anonymous=1 socket={}", socket.display()),
        "--fail=no".into(),
        "--load=module-alsa-sink device=default sink_name=saule tsched=0".into(),
        "--load=module-alsa-source device=default source_name=saule_microphone tsched=0".into(),
        "--load=module-suspend-on-idle timeout=3".into(),
    ]
}

/// Has the server start when an app connects. Asked for at the start and
/// again as each app opens: the server may have been installed since (a
/// first start fetches it after the desktop is there). Without it there
/// is no socket either, and apps play through ALSA where they can.
pub fn listen() {
    if LISTENING.load(Ordering::Relaxed) || !Path::new(SERVER).exists() {
        return;
    }
    let Some(socket) = socket() else {
        return;
    };
    // One that somebody else runs is used as it is.
    if UnixStream::connect(&socket).is_ok() {
        return;
    }
    let listener = match bind(&socket) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("saule-wayland: no sound for apps that use PulseAudio: {error}");
            return;
        }
    };
    let (servers, place) = match server_socket(&socket) {
        Ok(both) => both,
        Err(error) => {
            eprintln!("saule-wayland: no sound for apps that use PulseAudio: {error}");
            return;
        }
    };
    let Some(at) = servers.local_addr().ok().and_then(|at| at.as_pathname().map(Path::to_path_buf)) else {
        return;
    };
    LISTENING.store(true, Ordering::Relaxed);
    let started = std::thread::Builder::new()
        .name("sound".into())
        .spawn(move || loop {
            wait_for_one(&servers);
            serve(&servers, SERVER, &arguments(&at));
        })
        .and_then(|_| {
            std::thread::Builder::new().name("sound apps".into()).spawn(move || {
                let place = Arc::new(place);
                for app in listener.incoming() {
                    match app {
                        Ok(app) => crate::sound_gate::serve(app, place.clone()),
                        // Out of descriptors, say: not at once again.
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                }
            })
        });
    if let Err(error) = started {
        LISTENING.store(false, Ordering::Relaxed);
        eprintln!("saule-wayland: no sound for apps that use PulseAudio: {error}");
    }
}

/// The server's own socket, and the way to it: init's, where no app can
/// reach it. On another desktop, where apps are not told apart, one beside
/// the apps' own.
fn server_socket(apps: &Path) -> io::Result<(UnixListener, OwnedFd)> {
    if crate::apart::known() {
        let mut given = crate::apart::ask_init("sound server", None)?;
        let (Some(place), Some(listener)) = (given.pop(), given.pop()) else {
            return Err(io::Error::other("init gave no socket"));
        };
        return Ok((listener.into(), place));
    }
    let path = apps.with_file_name("server");
    let listener = bind(&path)?;
    let place = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH).open(&path)?;
    Ok((listener, place.into()))
}

/// The socket at `path`, in a folder of the person's own, in place of one
/// nobody listens on any more.
fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Some(folder) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    UnixListener::bind(path)
}

/// Asleep until an app waits at the socket. It is left there, for the
/// server to take.
fn wait_for_one(listener: &UnixListener) {
    let mut fd = libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    loop {
        // SAFETY: one pollfd over a descriptor that `listener` holds open.
        if unsafe { libc::poll(&mut fd, 1, -1) } > 0 {
            return;
        }
    }
}

/// Runs the server until it leaves. One that could not start leaves the
/// apps that wait hung up on, not waiting for ever: they go on without.
fn serve(listener: &UnixListener, server: &str, arguments: &[String]) {
    let began = Instant::now();
    let how = run(listener, server, arguments);
    let said = match how {
        Ok(status) if status.success() && began.elapsed() >= SERVED => return,
        Ok(status) => status.to_string(),
        Err(error) => error.to_string(),
    };
    eprintln!("saule-wayland: the sound server stopped as it started: {said}");
    hang_up(listener);
}

/// The server run with the socket as its descriptor 3, and told so as
/// systemd tells (sd_listen_fds(3)): with its own process number, which
/// only the process itself knows before it is the server. Hence the shell,
/// which becomes it.
fn run(listener: &UnixListener, server: &str, arguments: &[String]) -> io::Result<std::process::ExitStatus> {
    let socket: OwnedFd = listener.try_clone()?.into();
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "export LISTEN_FDS=1 LISTEN_PID=$$; exec \"$0\" \"$@\" 3<&0 0</dev/null", server])
        .args(arguments)
        .stdin(Stdio::from(socket))
        .stdout(Stdio::null());
    crate::apart::start(&mut command, &crate::apart::part("sound"))?.wait()
}

/// Everyone waiting at the socket, taken and let go of.
fn hang_up(listener: &UnixListener) {
    if listener.set_nonblocking(true).is_ok() {
        while listener.accept().is_ok() {}
        let _ = listener.set_nonblocking(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn the_server_plays_into_the_default_device_and_leaves_when_unused() {
        let args = arguments(Path::new("/x/native"));
        assert!(args.contains(&"-n".to_string()), "no configuration of its own");
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-sink device=default")));
        // The microphone too, for apps that record, let go of when unused.
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-source device=default")));
        assert!(args.iter().any(|a| a.starts_with("--load=module-suspend-on-idle")));
        assert!(args.contains(&"--fail=no".to_string()), "a computer without a microphone still plays");
        assert!(args.iter().any(|a| a.starts_with("--load=module-native-protocol-unix")));
        assert!(args.contains(&"--daemonize=no".to_string()));
        assert!(args.contains(&"--exit-idle-time=60".to_string()));
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-pulse-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    /// A server as PulseAudio is one: it believes `LISTEN_PID` only where
    /// it is its own, takes who waits at descriptor 3, answers, and leaves.
    const STAND_IN: &str = "import os,socket,sys,time\n\
        assert os.environ['LISTEN_PID'] == str(os.getpid()) and os.environ['LISTEN_FDS'] == '1'\n\
        app, _ = socket.socket(fileno=3).accept()\n\
        app.sendall(b'served')\n\
        app.close()\n\
        time.sleep(1.1)\n";

    #[test]
    fn an_app_that_connects_has_the_server_started_and_so_has_the_next_one() {
        let folder = folder("serve");
        let socket = folder.join("pulse/native");
        let listener = bind(&socket).unwrap();
        for _ in 0..2 {
            // The app is there before the server is.
            let mut app = UnixStream::connect(&socket).unwrap();
            wait_for_one(&listener);
            serve(&listener, "/usr/bin/python3", &["-c".into(), STAND_IN.into()]);
            let mut said = String::new();
            app.read_to_string(&mut said).unwrap();
            assert_eq!(said, "served");
            assert!(socket.exists(), "the socket outlives the server");
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn an_app_is_hung_up_on_where_the_server_cannot_start() {
        let folder = folder("fail");
        let socket = folder.join("pulse/native");
        let listener = bind(&socket).unwrap();
        let mut app = UnixStream::connect(&socket).unwrap();
        app.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = app.write_all(b"hello");
        serve(&listener, "/bin/false", &[]);
        // An end or a reset, and no wait.
        let answer = app.read(&mut [0; 8]);
        assert!(!matches!(&answer, Ok(n) if *n > 0), "{answer:?}");
        assert!(
            !matches!(&answer, Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)),
            "left waiting"
        );
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_socket_nobody_listens_on_is_replaced() {
        let folder = folder("stale");
        let socket = folder.join("pulse/native");
        drop(bind(&socket).unwrap());
        // A program another test starts has every descriptor of this process
        // from its fork until it runs, this one too: until then somebody
        // listens.
        let until = Instant::now() + Duration::from_secs(10);
        while UnixStream::connect(&socket).is_ok() {
            assert!(Instant::now() < until, "somebody still listens");
            std::thread::sleep(Duration::from_millis(1));
        }
        let _listener = bind(&socket).unwrap();
        assert!(UnixStream::connect(&socket).is_ok());
        let _ = std::fs::remove_dir_all(folder);
    }
}

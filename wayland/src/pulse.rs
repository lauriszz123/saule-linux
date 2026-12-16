//! Sound for Flathub apps (saule-linux#118).
//!
//! The system plays sound through ALSA alone: programs play into the
//! default device, mixed, and saule-system forwards it to the output
//! chosen (`../../system/src/sound.rs`). A Flatpak app's sandbox has no
//! sound devices; it reaches sound only through a PulseAudio server's
//! socket (`$XDG_RUNTIME_DIR/pulse/native`). So before a Flathub app is
//! opened, a PulseAudio server is started, playing into that same default
//! device, where the output chosen, Bluetooth and the volume all apply as
//! for any other program.
//!
//! Only then: a machine with no Flathub app open runs no server and pays
//! nothing for it. The server is ended a minute after the last Flathub
//! app has closed and the last program playing through it has gone
//! ([`watch`]), and the next app opened starts it again. Programs that
//! are not Flathub's find it too, once it runs (a game's SDL looks for
//! PulseAudio first), and one still playing kept no sound when the
//! server was ended under it.
//! It does not end itself when idle (`--exit-idle-time`): an app that
//! has played nothing yet (Epic Games' launcher before a video) is not
//! one of its clients, and a server that left a minute after the app
//! opened left the app silent for the rest of its life.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = "/usr/bin/pulseaudio";
/// How long the server stays once no Flathub app is open.
const IDLE: Duration = Duration::from_secs(60);
/// How often the open apps are looked at.
const LOOK: Duration = Duration::from_secs(5);
/// How long an app is held back for the server to start.
const START: Duration = Duration::from_secs(3);

/// Whether the program an app's entry starts (`program`, then `args`) is
/// a Flathub app: `flatpak run …`.
pub fn is_flatpak(program: &Path, args: &[String]) -> bool {
    program.file_name().is_some_and(|name| name == "flatpak") && args.first().is_some_and(|word| word == "run")
}

/// The server's socket, where the sandbox looks for it.
fn socket() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(Path::new(&runtime).join("pulse/native"))
}

/// What the server is started with: no configuration of its own, the
/// socket, the system's default ALSA device to play into and to record
/// from (the microphone), each let go of after a few seconds unused so
/// that other programs may open the card; and going on where there is
/// no microphone (`--fail=no`), rather than leaving apps silent.
pub fn arguments() -> Vec<String> {
    vec![
        "--daemonize=no".into(),
        "--exit-idle-time=-1".into(),
        "--use-pid-file=no".into(),
        "--realtime=no".into(),
        "--high-priority=no".into(),
        "--log-target=stderr".into(),
        "--log-level=warning".into(),
        "-n".into(),
        // Flatpak hands the sandbox the socket and not the server's
        // cookie; the socket's folder is the person's own (0700).
        "--load=module-native-protocol-unix auth-anonymous=1".into(),
        "--fail=no".into(),
        "--load=module-alsa-sink device=default sink_name=saule tsched=0".into(),
        "--load=module-alsa-source device=default source_name=saule_microphone tsched=0".into(),
        "--load=module-suspend-on-idle timeout=3".into(),
    ]
}

/// A server there for the app about to open: started, unless one is,
/// and waited for (up to `START`). Without PulseAudio on the system the
/// app opens anyway, silent as before.
pub fn ready() {
    let Some(socket) = socket() else {
        return;
    };
    if UnixStream::connect(&socket).is_ok() || !Path::new(SERVER).exists() {
        return;
    }
    let child = Command::new(SERVER)
        .args(arguments())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            eprintln!("saule-wayland: sound for Flathub apps did not start: {error}");
            return;
        }
    };
    let began = Instant::now();
    while began.elapsed() < START {
        if UnixStream::connect(&socket).is_ok() {
            break;
        }
        if let Ok(Some(status)) = child.try_wait() {
            eprintln!("saule-wayland: sound for Flathub apps stopped as it started: {status}");
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::spawn(move || watch(child, socket));
}

/// Ends the server once no Flathub app has been open, and no program
/// connected to it at `socket`, for [`IDLE`]; and waits for it, so it is
/// not left a zombie.
fn watch(mut child: std::process::Child, socket: PathBuf) {
    let mut none_since: Option<Instant> = None;
    loop {
        std::thread::sleep(LOOK);
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        let unix = std::fs::read_to_string("/proc/net/unix").unwrap_or_default();
        if any_flatpak_open(Path::new("/proc")) || connected(&unix, &socket) > 0 {
            none_since = None;
        } else if none_since.get_or_insert_with(Instant::now).elapsed() >= IDLE {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
    }
}

/// How many programs are connected to the server at `socket`, from the
/// kernel's list of Unix sockets (`/proc/net/unix`, as `unix`): each
/// connection the server took is listed under its socket's path,
/// connected (state 03); the socket it listens on is not.
fn connected(unix: &str, socket: &Path) -> usize {
    let path = socket.to_string_lossy();
    unix.lines()
        .skip(1)
        .filter(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            fields.len() >= 8 && fields[5] == "03" && fields[7] == path
        })
        .count()
}

/// Whether a process runs in a Flathub app's sandbox: one whose root
/// has Flatpak's `/.flatpak-info`.
fn any_flatpak_open(proc: &Path) -> bool {
    std::fs::read_dir(proc).into_iter().flatten().flatten().any(|entry| {
        entry.file_name().to_str().is_some_and(|name| name.bytes().all(|b| b.is_ascii_digit()))
            && entry.path().join("root/.flatpak-info").is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flathub_app_is_one_started_by_flatpak_run() {
        let run = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<String>>();
        assert!(is_flatpak(Path::new("/usr/bin/flatpak"), &run(&["run", "org.srb2.SRB2"])));
        assert!(!is_flatpak(Path::new("/usr/bin/flatpak"), &run(&["list"])));
        assert!(!is_flatpak(Path::new("/usr/bin/mpv"), &run(&["run"])));
    }

    #[test]
    fn the_server_plays_into_the_default_device() {
        let args = arguments();
        assert!(args.contains(&"-n".to_string()), "no configuration of its own");
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-sink device=default")));
        // The microphone too, for apps that record, let go of when unused.
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-source device=default")));
        assert!(args.iter().any(|a| a.starts_with("--load=module-suspend-on-idle")));
        assert!(args.contains(&"--fail=no".to_string()), "a computer without a microphone still plays");
        assert!(args.iter().any(|a| a.starts_with("--load=module-native-protocol-unix")));
        assert!(args.contains(&"--daemonize=no".to_string()));
    }

    #[test]
    fn the_server_never_leaves_by_itself_while_an_app_has_played_nothing() {
        // Ended by `watch` once no Flathub app is open, never when idle:
        // Epic Games opened, played nothing for a minute, and its videos
        // were silent from then on.
        let args = arguments();
        assert!(args.contains(&"--exit-idle-time=-1".to_string()), "{args:?}");
        assert!(!args.iter().any(|a| a.starts_with("--exit-idle-time=") && a != "--exit-idle-time=-1"));
    }

    #[test]
    fn a_flathub_app_is_open_while_a_process_runs_in_its_sandbox() {
        let proc = std::env::temp_dir().join(format!("saule-pulse-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&proc);
        std::fs::create_dir_all(proc.join("12/root")).unwrap();
        std::fs::create_dir_all(proc.join("self/root")).unwrap();
        std::fs::write(proc.join("self/root/.flatpak-info"), "[Application]\nname=x\n").unwrap();
        assert!(!any_flatpak_open(&proc), "an ordinary program, and no pid");
        std::fs::create_dir_all(proc.join("503/root")).unwrap();
        std::fs::write(proc.join("503/root/.flatpak-info"), "[Application]\nname=com.epicgames.launcher\n").unwrap();
        assert!(any_flatpak_open(&proc));
        let _ = std::fs::remove_dir_all(&proc);
    }

    #[test]
    fn the_server_stays_while_a_program_plays_through_it() {
        let dir = std::env::temp_dir().join(format!("saule-pulse-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let socket = dir.join("native");
        let _ = std::fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let unix = || std::fs::read_to_string("/proc/net/unix").unwrap();
        assert_eq!(connected(&unix(), &socket), 0, "listening is no program");
        let game = UnixStream::connect(&socket).unwrap();
        let (taken, _) = listener.accept().unwrap();
        assert_eq!(connected(&unix(), &socket), 1);
        drop(game);
        drop(taken);
        assert_eq!(connected(&unix(), &socket), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}

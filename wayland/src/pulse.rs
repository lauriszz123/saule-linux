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
//! nothing for it. The server leaves on its own a minute after its last
//! app has (`--exit-idle-time`), and the next app opened starts it again.

use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = "/usr/bin/pulseaudio";
/// How long a server with no app playing through it stays.
const IDLE: u32 = 60;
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
        format!("--exit-idle-time={IDLE}"),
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
    // Waited for when it leaves, so it is not left a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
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
    fn the_server_plays_into_the_default_device_and_leaves_when_idle() {
        let args = arguments();
        assert!(args.contains(&"-n".to_string()), "no configuration of its own");
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-sink device=default")));
        // The microphone too, for apps that record, let go of when unused.
        assert!(args.iter().any(|a| a.starts_with("--load=module-alsa-source device=default")));
        assert!(args.iter().any(|a| a.starts_with("--load=module-suspend-on-idle")));
        assert!(args.contains(&"--fail=no".to_string()), "a computer without a microphone still plays");
        assert!(args.iter().any(|a| a.starts_with("--load=module-native-protocol-unix")));
        assert!(args.contains(&format!("--exit-idle-time={IDLE}")));
        assert!(args.contains(&"--daemonize=no".to_string()));
    }
}

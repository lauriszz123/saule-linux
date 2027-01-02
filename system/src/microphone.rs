//! Who is recording from the microphone, for the bar's microphone and
//! its list of apps, each to be muted (#128).
//!
//! A program that records straight from the card holds one of its
//! capture streams, which the kernel says is running and whose it is
//! (`/proc/asound/cardN/pcmMc/subK/status`). Flathub apps record through
//! the PulseAudio server (`../../wayland/src/pulse.rs`), which then holds
//! the card; it is asked which apps it records for (`pactl list
//! source-outputs`), and mutes each on its own.
//!
//! In `microphone`, a line an app, tabs between fields:
//!
//!   app  ID  MUTED 0|1  NAME
//!
//! ID is `pulse:N` (PulseAudio's recording N) or `alsa:PID` (a program
//! recording from the card itself). The request `microphone mute ID 0|1`
//! mutes one: PulseAudio's on its own, a program at the card by the
//! microphone's own switch, which is every program's.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::account;
use crate::files;
use crate::sound::Sound;

const ASOUND: &str = "/proc/asound";
const PROC: &str = "/proc";
const RUNTIMES: &str = "/run/user";
const PACTL: &str = "/usr/bin/pactl";
const EVERY: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq)]
pub struct Recording {
    pub id: String,
    pub muted: bool,
    pub name: String,
}

#[derive(Clone)]
pub struct Microphone(Sound);

pub fn start(sound: Sound) -> Microphone {
    std::thread::spawn(|| {
        let mut said: Option<Vec<String>> = None;
        loop {
            let lines = lines(&recording_now());
            if said.as_ref() != Some(&lines) {
                files::say("microphone", &lines);
                said = Some(lines);
            }
            crate::pace::rest(EVERY);
        }
    });
    Microphone(sound)
}

impl Microphone {
    /// `mute ID 0|1`.
    pub fn ask(&self, rest: &str) {
        let words: Vec<&str> = rest.split_whitespace().collect();
        let ["mute", id, on] = words.as_slice() else {
            eprintln!("saule-system: unknown microphone request `{rest}`");
            return;
        };
        let on = *on == "1";
        if let Some(number) = id.strip_prefix("pulse:").filter(|n| n.chars().all(|c| c.is_ascii_digit())) {
            if let Some(server) = pulse_server() {
                let _ = Command::new(PACTL)
                    .args(["--server", &server, "set-source-output-mute", number, if on { "1" } else { "0" }])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        } else if id.starts_with("alsa:") {
            self.0.ask("input-mute", if on { "1" } else { "0" });
        }
    }
}

pub fn lines(recording: &[Recording]) -> Vec<String> {
    recording
        .iter()
        .map(|r| format!("app\t{}\t{}\t{}", r.id, u8::from(r.muted), r.name.replace(['\t', '\n'], " ")))
        .collect()
}

/// Everyone recording now.
fn recording_now() -> Vec<Recording> {
    let holders = holders(Path::new(ASOUND));
    let input_muted = fs::read_to_string(Path::new(files::FOLDER).join("sound"))
        .unwrap_or_default()
        .lines()
        .any(|line| line == "input-muted 1");
    let mut found = Vec::new();
    for pid in holders {
        let mut name = name_of(Path::new(PROC), pid);
        if name == "ffmpeg" && is_of(Path::new(PROC), pid, account::ids("display").map(|(uid, _)| uid)) {
            // The window manager's own: its recording of the screen.
            name = "Screen Recording".to_string();
        }
        if name == "pulseaudio" {
            // PulseAudio holds the card for the apps it records for.
            if let Some(server) = pulse_server() {
                let listed = Command::new(PACTL)
                    .args(["--server", &server, "list", "source-outputs"])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output();
                if let Ok(output) = listed {
                    found.extend(pulse_recordings(&String::from_utf8_lossy(&output.stdout)));
                }
            }
            continue;
        }
        found.push(Recording { id: format!("alsa:{pid}"), muted: input_muted, name });
    }
    found
}

/// The programs holding a capture stream that is running, in `asound`:
/// but for the loopback card's, which gives what programs play and no
/// microphone. The system's own forwarding reads it (`sound.rs`), and the
/// bar said something was recording whenever anything played.
fn holders(asound: &Path) -> Vec<u32> {
    let mut pids = Vec::new();
    for card in folders(asound).into_iter().filter(|p| name(p).starts_with("card")) {
        if fs::read_to_string(card.join("id")).is_ok_and(|id| id.trim() == "Loopback") {
            continue;
        }
        for stream in folders(&card).into_iter().filter(|p| name(p).starts_with("pcm") && name(p).ends_with('c')) {
            for sub in folders(&stream).into_iter().filter(|p| name(p).starts_with("sub")) {
                let status = fs::read_to_string(sub.join("status")).unwrap_or_default();
                if !status.lines().any(|line| line.trim() == "state: RUNNING") {
                    continue;
                }
                let owner = status.lines().find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    (key.trim() == "owner_pid").then(|| value.trim().parse::<u32>().ok()).flatten()
                });
                if let Some(pid) = owner.filter(|pid| !pids.contains(pid)) {
                    pids.push(pid);
                }
            }
        }
    }
    pids
}

/// What a program is called: the Linux app it is of, by its control group
/// (init's `apart.rs`: a Flathub app's id, `org.mozilla.firefox`), else its
/// command's name.
fn name_of(proc: &Path, pid: u32) -> String {
    let folder = proc.join(pid.to_string());
    let groups = fs::read_to_string(folder.join("cgroup")).unwrap_or_default();
    if let Some(app) = linux_app(&groups) {
        return app.to_string();
    }
    fs::read_to_string(folder.join("comm")).unwrap_or_default().trim().to_string()
}

/// The desktop entry of the Linux app in `/proc/PID/cgroup`: of
/// `0::/app/linux.slack-12`, `slack`.
fn linux_app(groups: &str) -> Option<&str> {
    let group = groups.lines().find_map(|line| line.strip_prefix("0::/app/"))?;
    let (id, _) = group.split('/').next()?.rsplit_once('-')?;
    id.strip_prefix("linux.").or_else(|| id.strip_prefix("home."))
}

/// Whether the program `pid` runs as the account `uid`.
fn is_of(proc: &Path, pid: u32, uid: Option<u32>) -> bool {
    let status = fs::read_to_string(proc.join(pid.to_string()).join("status")).unwrap_or_default();
    let real = status.lines().find_map(|line| line.strip_prefix("Uid:")?.split_whitespace().next()?.parse::<u32>().ok());
    uid.is_some() && real == uid
}

/// PulseAudio's recordings, from `pactl list source-outputs`.
fn pulse_recordings(text: &str) -> Vec<Recording> {
    let mut found: Vec<Recording> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(number) = line.strip_prefix("Source Output #") {
            found.push(Recording { id: format!("pulse:{}", number.trim()), muted: false, name: String::new() });
        } else if let Some(last) = found.last_mut() {
            if let Some(muted) = line.strip_prefix("Mute:") {
                last.muted = muted.trim() == "yes";
            } else if let Some(name) = line.strip_prefix("application.name = ") {
                last.name = name.trim().trim_matches('"').to_string();
            }
        }
    }
    found
}

/// The person's PulseAudio server, where one is running.
fn pulse_server() -> Option<String> {
    folders(Path::new(RUNTIMES))
        .into_iter()
        .map(|runtime| runtime.join("pulse/native"))
        .find(|socket| socket.exists())
        .map(|socket| format!("unix:{}", socket.display()))
}

fn folders(path: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
    all.sort();
    all
}

fn name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_capture_stream_is_its_owner_s_and_a_stopped_one_no_one_s() {
        let root = std::env::temp_dir().join(format!("saule-microphone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        put("card0/pcm0c/sub0/status", "state: RUNNING\nowner_pid   : 4242\ntrigger_time: 1.0\n");
        put("card0/pcm0p/sub0/status", "state: RUNNING\nowner_pid   : 99\n");
        put("card0/pcm1c/sub0/status", "closed\n");
        put("card1/pcm0c/sub0/status", "state: PREPARED\nowner_pid   : 7\n");
        // What is played, on its way through the loopback card.
        put("card7/id", "Loopback\n");
        put("card7/pcm1c/sub0/status", "state: RUNNING\nowner_pid   : 214\n");
        assert_eq!(holders(&root), vec![4242]);

        // A Flathub app is called by its id, another program by its name.
        put("proc/4242/comm", "arecord\n");
        assert_eq!(name_of(&root.join("proc"), 4242), "arecord");
        put("proc/4242/status", "Name:\tarecord\nUid:\t100\t100\t100\t100\n");
        assert!(is_of(&root.join("proc"), 4242, Some(100)));
        assert!(!is_of(&root.join("proc"), 4242, Some(1000)));
        assert!(!is_of(&root.join("proc"), 4242, None));
        put("proc/4242/cgroup", "0::/app/saule.terminal-3\n");
        assert_eq!(name_of(&root.join("proc"), 4242), "arecord");
        put("proc/4242/cgroup", "0::/app/linux.com.discordapp.Discord-12\n");
        assert_eq!(name_of(&root.join("proc"), 4242), "com.discordapp.Discord");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pulseaudio_s_recordings_are_each_an_app_with_whether_it_is_muted() {
        let text = "Source Output #12\n\tDriver: protocol-native.c\n\tMute: no\n\tProperties:\n\t\tmedia.name = \"Recording\"\n\t\tapplication.name = \"Discord\"\n\
            Source Output #15\n\tMute: yes\n\tProperties:\n\t\tapplication.name = \"OBS Studio\"\n";
        let found = pulse_recordings(text);
        assert_eq!(
            found,
            vec![
                Recording { id: "pulse:12".into(), muted: false, name: "Discord".into() },
                Recording { id: "pulse:15".into(), muted: true, name: "OBS Studio".into() },
            ]
        );
        assert_eq!(lines(&found)[1], "app\tpulse:15\t1\tOBS Studio");
    }
}

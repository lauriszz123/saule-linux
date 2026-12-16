//! The graphics files a machine's chips take, fetched over the internet,
//! and the driver chosen for NVIDIA's chips.
//!
//! A PC's AMD and NVIDIA chips need files beyond the system (the Radeons'
//! firmware, NVIDIA's own driver), which each release carries apart from
//! its update file (`../scripts/release.sh`): a machine downloads only
//! those of its own chips, signed as an update is. Which those are is
//! `saule-install graphics-wanted` (`../install/src/graphics.rs`), from
//! what init found the chips use (`/run/saule/graphics`).
//!
//! They are fetched after an update is installed, for the new version;
//! when the machine starts without them (a chip put in later, a system
//! updated from before there were any), for the version running; and
//! when NVIDIA's own driver is chosen and its files are not here yet.
//! Either way the driver is used once the machine restarts.
//!
//! The choice (`graphics choose automatic|nvidia|open`) is kept in
//! `/data/system/graphics`, which init reads as the machine starts. How
//! it stands is in `graphics`:
//!
//!   choice automatic|nvidia|open
//!   state idle | checking | downloading DONE TOTAL | installing | restart
//!         | failed WHY
//!
//! `downloading` says how far, in bytes, each hundredth of the way: Settings
//! shows it as a bar, as the download is over 100 MB.

use std::fs;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::files;
use crate::update;

const TOOL: &str = "/sbin/saule-install";
/// What init said of the chips as the machine started.
const STATE: &str = "/run/saule/graphics";
/// The choice, as init reads it.
const CHOICE: &str = "/data/system/graphics";
/// Where they are downloaded to, and let go of once installed.
const DOWNLOADS: &str = "/data/system/var/cache/graphics";
/// The machine has started and its network come up, roughly.
const FIRST_LOOK: Duration = Duration::from_secs(75);
const LOOK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// A release's graphics file, as its note says:
/// `graphics NAME FILE SIZE SHA256`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GraphicsFile {
    pub name: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

impl GraphicsFile {
    /// One from the words after `graphics`, if they make one.
    pub fn parse(value: &str) -> Option<GraphicsFile> {
        let words: Vec<&str> = value.split_whitespace().collect();
        let [name, file, size, sha256] = words.as_slice() else {
            return None;
        };
        let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        let hex = sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit());
        let size = size.parse().ok()?;
        (plain(name) && plain(file) && file.ends_with(".graphics") && hex).then(|| GraphicsFile {
            name: name.to_string(),
            file: file.to_string(),
            size,
            sha256: sha256.to_lowercase(),
        })
    }
}

struct Status {
    state: String,
}

/// How the graphics files stand, and the turn to fetch them: one fetch at
/// a time, so a choice tapped several times, the look at startup and an
/// update's own fetch never download one file to one place together and
/// spoil it for each other (#116). Whoever waits finds the files there
/// and has nothing left to do.
#[derive(Clone)]
pub struct Graphics(Arc<Mutex<Status>>, Arc<Mutex<()>>);

pub fn start() -> Graphics {
    let init_said = fs::read_to_string(STATE).unwrap_or_default();
    let graphics = Graphics(
        Arc::new(Mutex::new(Status {
            state: first_state(&init_said).to_string(),
        })),
        Arc::new(Mutex::new(())),
    );
    graphics.say();
    if fs::read_to_string(STATE).is_ok_and(|state| state.lines().any(|line| line.starts_with("wanted "))) {
        let this = graphics.clone();
        std::thread::spawn(move || {
            std::thread::sleep(FIRST_LOOK);
            // Until they come: every few hours, as updates are looked for.
            while !this.bring(&update::version(), None) {
                std::thread::sleep(LOOK_EVERY);
            }
        });
    }
    graphics
}

/// `stopped` when the last start stopped as NVIDIA's driver started, and
/// init chose the open driver in its place (`init/src/graphics/mod.rs`).
fn first_state(init_said: &str) -> &'static str {
    if init_said.lines().any(|line| line.starts_with("stopped ")) {
        "stopped"
    } else {
        "idle"
    }
}

fn choice() -> String {
    let chosen = fs::read_to_string(CHOICE).unwrap_or_default();
    match chosen.trim() {
        "nvidia" | "open" => chosen.trim().to_string(),
        _ => "automatic".to_string(),
    }
}

impl Graphics {
    fn say(&self) {
        let state = self.0.lock().map(|s| s.state.clone()).unwrap_or_default();
        files::say("graphics", &[format!("choice {}", choice()), format!("state {state}")]);
    }

    fn state(&self) -> String {
        self.0.lock().map(|s| s.state.clone()).unwrap_or_default()
    }

    /// Run `f` when no other fetch is running.
    fn in_turn<T>(&self, f: impl FnOnce() -> T) -> T {
        let _turn = self.1.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        f()
    }

    fn set(&self, state: &str) {
        if let Ok(mut status) = self.0.lock() {
            status.state = state.to_string();
        }
        self.say();
    }

    pub fn ask(&self, rest: &str) {
        let Some(chosen) = rest.strip_prefix("choose ") else {
            eprintln!("saule-system: unknown graphics request `{rest}`");
            return;
        };
        let chosen = chosen.trim();
        if !matches!(chosen, "automatic" | "nvidia" | "open") {
            return;
        }
        if let Err(error) = fs::write(CHOICE, format!("{chosen}\n")) {
            eprintln!("saule-system: could not keep the graphics choice: {error}");
            return;
        }
        // Left saying so while a download or an install runs; it says
        // restart once done. NVIDIA's own driver chosen, its files are
        // looked for first: Settings says so at once, rather than that the
        // change takes effect after restarting with nothing there yet.
        let state = self.state();
        if !state.starts_with("downloading") && state != "installing" {
            self.set(if chosen == "open" { "restart" } else { "checking" });
        }
        // NVIDIA's own driver chosen: its files, if they are not here.
        if chosen != "open" {
            let this = self.clone();
            std::thread::spawn(move || {
                // Already here: nothing to fetch, only to restart.
                if this.bring(&update::version(), None) && this.state() == "checking" {
                    this.set("restart");
                }
            });
        }
    }

    /// Fetch and install the graphics files this machine's chips take in
    /// `version` and does not have, from `offered` (the release's note,
    /// asked for when not given). Whether nothing is left wanting.
    pub fn bring(&self, version: &str, offered: Option<&[GraphicsFile]>) -> bool {
        self.in_turn(|| self.bring_now(version, offered))
    }

    fn bring_now(&self, version: &str, offered: Option<&[GraphicsFile]>) -> bool {
        let wanted = match Command::new(TOOL).args(["graphics-wanted", version]).stdin(Stdio::null()).output() {
            Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(|line| line.trim().to_string())
                .filter(|line| !line.is_empty())
                .collect::<Vec<String>>(),
            _ => return false,
        };
        if wanted.is_empty() {
            return true;
        }
        let asked;
        let offered = match offered {
            Some(offered) => offered,
            None => match update::release_of(version) {
                Ok(release) => {
                    asked = release.graphics;
                    &asked[..]
                }
                Err(why) => {
                    self.set(&format!("failed {why}"));
                    return false;
                }
            },
        };
        self.set("downloading");
        let _ = fs::create_dir_all(DOWNLOADS);
        for name in &wanted {
            let Some(file) = offered.iter().find(|file| &file.name == name) else {
                self.set("failed The graphics driver for this computer is not available.");
                return false;
            };
            let to = format!("{DOWNLOADS}/{}", file.file);
            let url = format!("{}/v{version}/{}", update::FILES, file.file);
            let mut told = u64::MAX;
            let got = update::download(&url, &to, |done, total| {
                let total = if total > 0 { total } else { file.size };
                let step = (done * 100).checked_div(total).unwrap_or(0);
                if step != told {
                    told = step;
                    self.set(&downloading(done, total));
                }
            });
            if got.as_deref() != Ok(file.sha256.as_str()) {
                let _ = fs::remove_file(&to);
                // The detail is for the report; Settings says its own words.
                let detail = match got {
                    Ok(sha) => format!("{} came with sha256 {sha}, not {}", file.file, file.sha256),
                    Err(why) => format!("{}: {why}", file.file),
                };
                eprintln!("saule-system: graphics: {detail}");
                self.set(&format!(
                    "failed The graphics driver could not be downloaded. Check the internet connection. ({detail})"
                ));
                return false;
            }
            self.set("installing");
            let installed = Command::new(TOOL).args(["graphics", &to]).stdin(Stdio::null()).output();
            let _ = fs::remove_file(&to);
            let why = match installed {
                Ok(output) if output.status.success() => None,
                Ok(output) => Some(said_by(&output.stderr)),
                Err(error) => Some(error.to_string()),
            };
            // The installer's own words, for the report: they were let go
            // of, and a report said only that it failed.
            if let Some(why) = why {
                eprintln!("saule-system: graphics: {} not installed: {why}", file.file);
                self.set(&format!("failed The graphics driver could not be installed. ({why})"));
                return false;
            }
        }
        self.set("restart");
        true
    }
}

/// The state while `done` of `total` bytes are downloaded.
fn downloading(done: u64, total: u64) -> String {
    format!("downloading {done} {total}")
}

/// What a program said on its error output, on one line: its last line.
fn said_by(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().map(str::trim).rfind(|line| !line.is_empty());
    line.unwrap_or("no reason given").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_stopped_by_the_driver_is_said() {
        assert_eq!(first_state("choice open\nstopped nvidia-580\nchip 0000:02:00.0 10de:139b none"), "stopped");
        assert_eq!(first_state("choice nvidia\nchip 0000:02:00.0 10de:139b nvidia"), "idle");
    }

    #[test]
    fn how_far_and_why_are_said() {
        assert_eq!(downloading(5_000_000, 113_000_000), "downloading 5000000 113000000");
        assert_eq!(said_by(b"step verify\nThere isn't enough space on the disk.\n\n"), "There isn't enough space on the disk.");
        assert_eq!(said_by(b""), "no reason given");
    }

    /// Six taps on NVIDIA in three seconds started six downloads of one
    /// file to one place, which spoiled each other (#116): fetches wait
    /// for one another instead.
    #[test]
    fn fetches_take_turns() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let graphics = Graphics(
            Arc::new(Mutex::new(Status { state: "idle".into() })),
            Arc::new(Mutex::new(())),
        );
        let inside = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let taps: Vec<_> = (0..6)
            .map(|_| {
                let (graphics, inside, most) = (graphics.clone(), inside.clone(), most.clone());
                std::thread::spawn(move || {
                    graphics.in_turn(|| {
                        let now = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(20));
                        inside.fetch_sub(1, Ordering::SeqCst);
                    })
                })
            })
            .collect();
        for tap in taps {
            tap.join().unwrap();
        }
        assert_eq!(most.load(Ordering::SeqCst), 1, "two fetches ran at once");
    }

    #[test]
    fn a_release_names_its_graphics_files() {
        let sha = "AB".repeat(32);
        let file = GraphicsFile::parse(&format!("amd saule-linux-2026.12.16.1200-amd.graphics 46137344 {sha}"));
        assert_eq!(
            file,
            Some(GraphicsFile {
                name: "amd".into(),
                file: "saule-linux-2026.12.16.1200-amd.graphics".into(),
                size: 46137344,
                sha256: "ab".repeat(32),
            })
        );
        assert_eq!(GraphicsFile::parse(&format!("amd ../x.graphics 1 {sha}")), None);
        assert_eq!(GraphicsFile::parse(&format!("amd x.update 1 {sha}")), None);
        assert_eq!(GraphicsFile::parse("amd x.graphics 1 abc"), None);
        assert_eq!(GraphicsFile::parse("amd x.graphics"), None);
    }
}

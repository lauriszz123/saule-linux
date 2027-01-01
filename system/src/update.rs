//! Updating the system: from a file, or from the internet.
//!
//! An update file is applied here, as root: `saule-install update` checks
//! that it is signed by the system's maker and writes it over the
//! system's own partition (../install/src/update.rs). The new system is
//! the one the machine starts next.
//!
//! Updates over the internet are releases of the saule-linux repository
//! on GitHub (`scripts/release.sh`): a tag per version, holding the
//! update file and `release.txt`, a note of what it is:
//!
//!   SAULE-RELEASE 1
//!   version 2026.12.15.0130
//!   file saule-linux-2026.12.15.0130.update
//!   size 151439804
//!   sha256 41dd7c…
//!   notes
//!   What is new, one line after another, to the end.
//!
//! The newest release's note is always at the same address. It is looked
//! at a minute after the system starts, every six hours after, and when
//! asked (`update check`); a newer version is said to be there, with its
//! notes, and downloaded and installed when asked (`update download`):
//! the file is checked against the note's SHA-256 as it comes, and then
//! installed as one from a drive is, its signature checked. Fetching is
//! `pkg get` and `pkg download`, which have HTTPS already.
//!
//! How it stands, in `update`:
//!
//!   version 2026.11.25.1822        the system running now
//!   state idle | installing | done VERSION | failed WHY
//!   online idle | checking | current | available | downloading | failed WHY
//!   latest VERSION                 the newest release, once looked at
//!   size BYTES                     its update file's size
//!   progress DONE TOTAL            while it downloads
//!   checked SECONDS                when it was last looked at (Unix time)
//!
//! and the newest release's notes in `update-notes`.
//!
//! The requests: `update PATH` (only a file where update files are looked
//! for is taken: on a drive, in somebody's home, or downloaded here),
//! `update check` and `update download`.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::files;
use crate::graphics::{Graphics, GraphicsFile};

const TOOL: &str = "/sbin/saule-install";
const PKG: &str = "/bin/pkg";
const RELEASE: &str = "/etc/saule-release";
/// Where the newest release's note is: GitHub sends the latest release's
/// asset of that name. `SAULE_UPDATE_FEED` names another (a test's).
const FEED: &str = "https://github.com/lauriszz123/saule-linux/releases/latest/download/release.txt";
/// The newest release as GitHub's API says it: its tag is fresh at once,
/// where `FEED`'s link was seen pointing at the release before for more
/// than ten minutes after a new one went out.
const LATEST: &str = "https://api.github.com/repos/lauriszz123/saule-linux/releases/latest";
/// Where a release's files are, by its tag (`v` and its version).
pub const FILES: &str = "https://github.com/lauriszz123/saule-linux/releases/download";
/// Where an update is downloaded to: on the data disk, kept until the
/// next one.
const DOWNLOADS: &str = "/data/system/var/cache/update";
/// The newest release's notes, beside the status.
const NOTES: &str = "update-notes";
const FIRST_LOOK: Duration = Duration::from_secs(60);
const LOOK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// A release, as its note says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
    pub notes: String,
    /// The graphics files beside the update (`graphics.rs`).
    pub graphics: Vec<GraphicsFile>,
}

#[derive(Default)]
struct Status {
    /// Installing: idle | installing | done VERSION | failed WHY.
    state: String,
    /// Online: idle | checking | current | available | downloading | failed WHY.
    online: String,
    latest: Option<Release>,
    progress: Option<(u64, u64)>,
    checked: u64,
}

#[derive(Clone)]
pub struct Update(Arc<Mutex<Status>>, Graphics);

pub fn start(graphics: Graphics) -> Update {
    let update = Update(
        Arc::new(Mutex::new(Status {
            state: "idle".to_string(),
            online: "idle".to_string(),
            ..Status::default()
        })),
        graphics,
    );
    update.say();
    let looking = update.clone();
    std::thread::spawn(move || {
        tidy();
        std::thread::sleep(FIRST_LOOK);
        loop {
            looking.check();
            std::thread::sleep(LOOK_EVERY);
        }
    });
    update
}

/// What is of no use on the system partition taken away, once at each
/// start (`saule-install tidy`): what a write cut short left, versions
/// neither running nor next. Said in the log, where anything was.
fn tidy() {
    match Command::new(TOOL).arg("tidy").stdin(Stdio::null()).output() {
        Ok(output) => {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                eprintln!("saule-system: system disk: {line}");
            }
            if !output.status.success() {
                let why = String::from_utf8_lossy(&output.stderr);
                eprintln!("saule-system: system disk not tidied: {}", why.trim());
            }
        }
        Err(e) => eprintln!("saule-system: system disk not tidied: {e}"),
    }
    crate::start_menu::settle();
}

/// The version of the system running: the first line of its release
/// file, or "unknown".
pub fn version() -> String {
    fs::read_to_string(RELEASE)
        .ok()
        .and_then(|text| text.lines().next().map(|line| line.trim().to_string()))
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Whether `path` is somewhere update files are looked for, and names a
/// file with nothing odd in the way to it.
fn acceptable(path: &str) -> bool {
    let places = ["/run/media/", "/data/home/", "/home/", "/data/system/var/cache/update/"];
    places.iter().any(|place| path.starts_with(place))
        && !path.split('/').any(|part| part == "..")
        && !path.contains('\n')
}

/// A release's note (see the top of this file), or why it is not one.
/// The tag (`v` and a version) in GitHub's answer about a release, if it
/// is one: nothing but digits and dots after the `v`.
pub fn newest_tag(json: &str) -> Option<String> {
    let at = json.find("\"tag_name\"")?;
    let rest = &json[at + "\"tag_name\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let tag = &rest[..rest.find('"')?];
    let version = tag.strip_prefix('v')?;
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some(tag.to_string())
}

pub fn parse_release(text: &str) -> Result<Release, String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("SAULE-RELEASE 1") {
        return Err("The update server answered with something else.".to_string());
    }
    let mut release = Release::default();
    let mut notes: Vec<&str> = Vec::new();
    let mut in_notes = false;
    for line in lines {
        if in_notes {
            notes.push(line);
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let value = value.trim();
        match key.trim() {
            "version" => release.version = value.to_string(),
            "file" => release.file = value.to_string(),
            "size" => release.size = value.parse().unwrap_or(0),
            "sha256" => release.sha256 = value.to_lowercase(),
            "graphics" => release.graphics.extend(GraphicsFile::parse(value)),
            "notes" => in_notes = true,
            _ => {}
        }
    }
    release.notes = notes.join("\n").trim().to_string();
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    if !plain(&release.version) || !plain(&release.file) || !release.file.ends_with(".update") {
        return Err("The update server's note is not complete.".to_string());
    }
    if release.sha256.len() != 64 || !release.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("The update server's note is not complete.".to_string());
    }
    Ok(release)
}

/// Whether version `a` comes before `b`: numbers between dots, compared
/// one by one. Not when either is not such a number.
pub fn older(a: &str, b: &str) -> bool {
    let parse = |v: &str| v.split('.').map(|p| p.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    match (parse(a), parse(b)) {
        (Some(x), Some(y)) => x < y,
        _ => false,
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The note of the release of `version`.
pub fn release_of(version: &str) -> Result<Release, String> {
    pkg(&["get", &format!("{FILES}/v{version}/release.txt")])
        .map_err(|_| "Unable to reach the update server. Check the internet connection.".to_string())
        .and_then(|text| parse_release(&text))
}

/// `pkg download` of `url` into `to`, `progress` told as it comes; the
/// file's SHA-256.
pub fn download(url: &str, to: &str, mut progress: impl FnMut(u64, u64)) -> Result<String, String> {
    let mut child = Command::new(PKG)
        .args(["download", url, to])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Software Update is not available on this system.".to_string())?;
    let mut hash = String::new();
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("progress ") {
                let mut parts = rest.split(' ').map(|p| p.parse::<u64>().unwrap_or(0));
                progress(parts.next().unwrap_or(0), parts.next().unwrap_or(0));
            } else if let Some(rest) = line.strip_prefix("sha256 ") {
                hash = rest.trim().to_lowercase();
            }
        }
    }
    let ok = child.wait().is_ok_and(|status| status.success());
    if !ok || hash.is_empty() {
        return Err("The update could not be downloaded. Check the internet connection.".to_string());
    }
    Ok(hash)
}

/// `pkg ARGS…`, its standard output if it worked, else what it said.
fn pkg(args: &[&str]) -> Result<String, String> {
    let output = Command::new(PKG)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Software Update is not available on this system.".to_string())?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
}

impl Update {
    fn say(&self) {
        let Ok(status) = self.0.lock() else { return };
        let mut lines = vec![
            format!("version {}", version()),
            format!("state {}", status.state),
            format!("online {}", status.online),
        ];
        if let Some(latest) = &status.latest {
            lines.push(format!("latest {}", latest.version));
            lines.push(format!("size {}", latest.size));
        }
        if let Some((done, total)) = status.progress {
            lines.push(format!("progress {done} {total}"));
        }
        if status.checked > 0 {
            lines.push(format!("checked {}", status.checked));
        }
        let notes = status.latest.as_ref().map(|r| r.notes.clone()).unwrap_or_default();
        drop(status);
        files::say(NOTES, &[notes]);
        files::say("update", &lines);
    }

    fn change(&self, how: impl FnOnce(&mut Status)) {
        if let Ok(mut status) = self.0.lock() {
            how(&mut status);
        }
        self.say();
    }

    fn busy(&self) -> bool {
        self.0.lock().is_ok_and(|s| {
            s.state == "installing" || s.online == "checking" || s.online == "downloading"
        })
    }

    pub fn ask(&self, rest: &str) {
        match rest.trim() {
            "check" => {
                let this = self.clone();
                std::thread::spawn(move || this.check());
            }
            "download" => {
                let this = self.clone();
                std::thread::spawn(move || this.download());
            }
            path => self.install(path.to_string()),
        }
    }

    /// Look at the newest release.
    fn check(&self) {
        if self.busy() {
            return;
        }
        self.change(|s| s.online = "checking".to_string());
        let feed = std::env::var("SAULE_UPDATE_FEED").unwrap_or_else(|_| {
            // The newest release's note by its tag; the latest link only
            // where the API cannot be asked (offline, or asked too often).
            pkg(&["get", LATEST])
                .ok()
                .and_then(|json| newest_tag(&json))
                .map_or_else(|| FEED.to_string(), |tag| format!("{FILES}/{tag}/release.txt"))
        });
        let found = pkg(&["get", &feed])
            .map_err(|_| "Unable to check for updates. Check the internet connection.".to_string())
            .and_then(|text| parse_release(&text));
        let running = version();
        self.change(|s| {
            s.checked = now();
            match found {
                Ok(release) => {
                    s.online = if older(&running, &release.version) { "available" } else { "current" }.to_string();
                    s.latest = Some(release);
                }
                Err(why) => s.online = format!("failed {why}"),
            }
        });
    }

    /// Download the newest release, then install it.
    fn download(&self) {
        let release = match self.0.lock() {
            Ok(s) if s.online == "available" && s.state != "installing" => s.latest.clone(),
            _ => None,
        };
        let Some(release) = release else { return };
        self.change(|s| {
            s.online = "downloading".to_string();
            s.progress = Some((0, release.size));
        });
        let _ = fs::create_dir_all(DOWNLOADS);
        // Earlier downloads go: one update's room is all that is kept.
        if let Ok(entries) = fs::read_dir(DOWNLOADS) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy() != release.file {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        let to = format!("{DOWNLOADS}/{}", release.file);
        let url = format!("{FILES}/v{}/{}", release.version, release.file);
        let got = self.fetch(&url, &to);
        match got {
            Ok(hash) if hash == release.sha256 => {
                self.change(|s| {
                    s.online = "available".to_string();
                    s.progress = None;
                });
                self.install(to);
            }
            Ok(_) => {
                let _ = fs::remove_file(&to);
                self.change(|s| {
                    s.online = "failed The update did not download correctly. Try again.".to_string();
                    s.progress = None;
                });
            }
            Err(why) => self.change(|s| {
                s.online = format!("failed {why}");
                s.progress = None;
            }),
        }
    }

    /// `pkg download`, its progress said as it comes; the file's SHA-256.
    fn fetch(&self, url: &str, to: &str) -> Result<String, String> {
        download(url, to, |done, total| {
            self.change(|s| {
                let total = if total > 0 { total } else { s.progress.map_or(0, |p| p.1) };
                s.progress = Some((done, total));
            });
        })
    }

    /// Install the update in the file at `path`.
    fn install(&self, path: String) {
        let busy = self.0.lock().is_ok_and(|s| s.state == "installing");
        if busy {
            return;
        }
        if !acceptable(&path) || !Path::new(&path).is_file() {
            self.change(|s| s.state = "failed The update file is not valid for this system.".to_string());
            return;
        }
        if !Path::new(TOOL).exists() {
            self.change(|s| s.state = "failed Software Update is not available on this system.".to_string());
            return;
        }
        self.change(|s| s.state = "installing".to_string());

        let this = self.clone();
        std::thread::spawn(move || {
            let output = Command::new(TOOL)
                .args(["update", &path])
                .stdin(Stdio::null())
                .output();
            let state = match output {
                Ok(output) if output.status.success() => {
                    let said = String::from_utf8_lossy(&output.stdout);
                    let version = said
                        .lines()
                        .find_map(|line| line.strip_prefix("done "))
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    // The graphics files of this machine's chips, for the
                    // new version: from the release just downloaded, else
                    // asked for. Without them it starts as it would have
                    // before them, and fetches them then.
                    let offered = this.0.lock().ok().and_then(|s| s.latest.clone());
                    let offered = offered.filter(|release| release.version == version).map(|r| r.graphics);
                    this.1.bring(&version, offered.as_deref());
                    format!("done {version}")
                }
                Ok(output) => {
                    let why = String::from_utf8_lossy(&output.stderr);
                    let why = why.lines().last().unwrap_or("").trim().to_string();
                    if why.is_empty() {
                        "failed The update could not be installed.".to_string()
                    } else {
                        format!("failed {why}")
                    }
                }
                Err(_) => "failed The update could not be started.".to_string(),
            };
            this.change(|s| {
                s.state = state;
                // Installed: nothing newer is waiting any more.
                if s.state.starts_with("done") {
                    s.online = "current".to_string();
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_newest_tag_is_read_from_githubs_answer() {
        let json = r#"{"url":"x","id":1,"tag_name": "v2026.12.15.1802","name":"Saule Linux"}"#;
        assert_eq!(super::newest_tag(json).as_deref(), Some("v2026.12.15.1802"));
        assert_eq!(super::newest_tag(r#"{"tag_name":"v1.2"}"#).as_deref(), Some("v1.2"));
    }

    #[test]
    fn anything_else_is_not_a_tag() {
        assert_eq!(super::newest_tag(r#"{"message":"API rate limit exceeded"}"#), None);
        assert_eq!(super::newest_tag(r#"{"tag_name":"v1/../../x"}"#), None);
        assert_eq!(super::newest_tag(r#"{"tag_name":"1.2"}"#), None);
        assert_eq!(super::newest_tag(r#"{"tag_name":"v"}"#), None);
        assert_eq!(super::newest_tag(""), None);
    }

    use super::*;

    #[test]
    fn an_update_is_taken_only_from_where_they_are_looked_for() {
        assert!(acceptable("/run/media/PHOTOS/saule-linux.update"));
        assert!(acceptable("/data/home/ada/Downloads/x.update"));
        assert!(acceptable("/data/system/var/cache/update/saule-linux-1.update"));
        assert!(!acceptable("/etc/passwd"));
        assert!(!acceptable("/run/media/../../etc/passwd"));
        assert!(!acceptable("/data/system/var/cache/update/../../../etc/passwd"));
        assert!(!acceptable("relative.update"));
        assert!(!acceptable("/run/media/a\nb"));
    }

    const NOTE: &str = "SAULE-RELEASE 1\nversion 2026.12.15.0130\nfile saule-linux-2026.12.15.0130.update\nsize 151439804\nsha256 41DD7CF61FBC293DBC19E3D2522F3715D4AFB673A101974C1784DCCF027AE655\ngraphics amd saule-linux-2026.12.15.0130-amd.graphics 46137344 2CABE10253005F55BF4BBC0EBB25C0964D66F7C4121FFA47853FF1E70EA1AA54\nnotes\n## Saule Linux 2026.12.15.0130\n\n- Glass blurs again.\n";

    #[test]
    fn a_release_s_note_says_what_it_is_and_what_is_new() {
        let release = parse_release(NOTE).unwrap();
        assert_eq!(release.version, "2026.12.15.0130");
        assert_eq!(release.file, "saule-linux-2026.12.15.0130.update");
        assert_eq!(release.size, 151439804);
        assert_eq!(release.sha256, "41dd7cf61fbc293dbc19e3d2522f3715d4afb673a101974c1784dccf027ae655");
        assert_eq!(release.notes, "## Saule Linux 2026.12.15.0130\n\n- Glass blurs again.");
        assert_eq!(release.graphics.len(), 1);
        assert_eq!(release.graphics[0].name, "amd");
        assert_eq!(release.graphics[0].size, 46137344);
    }

    #[test]
    fn a_note_that_is_not_one_or_is_not_whole_is_refused() {
        assert!(parse_release("<html>Not Found</html>").is_err());
        assert!(parse_release(&NOTE.replace("sha256 41DD", "sha256 41")).is_err());
        assert!(parse_release(&NOTE.replace("file saule-linux-2026.12.15.0130.update", "file ../../etc/passwd")).is_err());
        assert!(parse_release(&NOTE.replace("version 2026.12.15.0130", "version 1 2")).is_err());
    }

    #[test]
    fn only_a_newer_version_is_offered() {
        assert!(older("2026.12.14.2146", "2026.12.15.0130"));
        assert!(!older("2026.12.15.0130", "2026.12.15.0130"));
        assert!(!older("2026.12.15.0130", "2026.12.14.2146"));
        assert!(older("2026.12.9.2351", "2026.12.14.2146"));
        assert!(!older("unknown", "2026.12.15.0130"));
    }
}

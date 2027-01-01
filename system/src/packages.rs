//! Updating the installed programs (pkg's Ubuntu packages) from
//! Settings' Software Update, as root: looking for newer versions in the
//! archive, and installing those that are chosen.
//!
//! How it stands, in `packages`:
//!
//!   state idle | checking | installing | failed WHY
//!   checked 1796834552             when it last looked, in Unix seconds
//!   update NAME FROM TO BYTES WHAT one a package with a newer version,
//!                                  between tabs; FROM is "-" for one
//!                                  not installed that others need
//!   doing STAGE INDEX COUNT NAME PERCENT ALL
//!                                  while installing: pkg's last
//!                                  `progress` line (pkg's main.rs)
//!
//! The requests: `packages check`, and `packages upgrade NAME…` (only
//! names pkg could have, and only those it says are out of date).
//!
//! pkg runs at the lowest priority, as the tools it installs do: it is
//! work nobody needs to wait on, beside what the computer is doing.

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::fs;
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::files;
use crate::tools::background;

const PKG: &str = "/bin/pkg";
const SYSTEM: &str = "/data/system";
/// pkg's lists of the archive: when they were last read is when updates
/// were last looked for.
const LISTS: &str = "/data/system/var/lib/pkg/lists/index";
/// How long after the system starts the updates found before are listed
/// again: reading the lists is a few seconds' work on a netbook, and not
/// to be done while everything else is starting.
const RELIST_AFTER: Duration = Duration::from_secs(60);

/// How long after the start what an older pkg left undone is done, and how
/// long until it is tried again where there is no network.
const MEND_AFTER: Duration = Duration::from_secs(20);
const MEND_AGAIN: Duration = Duration::from_secs(5 * 60);

#[derive(Default)]
struct Stands {
    state: String,
    checked: u64,
    outdated: Vec<Outdated>,
    /// pkg's last progress line, without its first word.
    doing: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Outdated {
    name: String,
    from: String,
    to: String,
    bytes: u64,
    what: String,
}

#[derive(Clone)]
pub struct Packages(Arc<Mutex<Stands>>);

pub fn start() -> Packages {
    // When it last looked is the lists' date, said at once: Software
    // Update said "Never checked" for the minute before they were read.
    let packages = Packages(Arc::new(Mutex::new(Stands {
        state: "idle".into(),
        checked: lists_read(),
        ..Stands::default()
    })));
    packages.say();
    // What was found before the computer was last started: the lists
    // pkg read then are still there, and say when that was.
    let later = packages.clone();
    std::thread::spawn(move || {
        std::thread::sleep(RELIST_AFTER);
        if Path::new(PKG).exists() && Path::new(LISTS).exists() && !later.busy() {
            later.list_outdated();
        }
    });
    std::thread::spawn(|| {
        std::thread::sleep(MEND_AFTER);
        while !mended() {
            std::thread::sleep(MEND_AGAIN);
        }
    });
    let _ = ONE.set(packages.clone());
    packages
}

/// The one there is, for the apps (`apps.rs`), which pkg installs as well.
static ONE: OnceLock<Packages> = OnceLock::new();

/// Whether `package` is listed with a newer version than the one installed.
pub fn outdated(package: &str) -> bool {
    ONE.get().is_some_and(|all| all.0.lock().is_ok_and(|s| lists(&s.outdated, package)))
}

/// One waiting for its update, not one that others need now.
fn lists(outdated: &[Outdated], package: &str) -> bool {
    outdated.iter().any(|o| o.name == package && !o.from.is_empty())
}

/// Apps' updates were installed: `package` is up to date, which is said at
/// once, and what is out of date is listed again.
pub fn relist(package: Option<&str>) {
    if let Some(all) = ONE.get().filter(|all| !all.busy()) {
        if let Some(package) = package {
            if let Ok(mut stands) = all.0.lock() {
                stands.outdated.retain(|o| o.name != package);
            }
            all.say();
        }
        all.list_outdated();
    }
}

/// What an older pkg left undone of what is installed, done once after an
/// update of the system (`pkg mend`), quietly: nothing of it is anybody's
/// to decide. At every other start pkg sees at once that there is nothing.
/// Whether it is done, or there is no disk to do it on.
fn mended() -> bool {
    if !Path::new(PKG).exists() || !Path::new(SYSTEM).is_dir() {
        return true;
    }
    match pkg(&["mend"]) {
        Ok(_) => true,
        Err(why) => {
            eprintln!("saule-system: packages: what is installed is not mended yet: {why}");
            false
        }
    }
}

/// When pkg last read the archive's lists, in Unix seconds; 0 for never.
fn lists_read() -> u64 {
    fs::metadata(LISTS)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Packages {
    fn say(&self) {
        let Ok(stands) = self.0.lock() else {
            return;
        };
        let mut lines = vec![format!("state {}", stands.state), format!("checked {}", stands.checked)];
        if !stands.doing.is_empty() {
            lines.push(format!("doing {}", stands.doing));
        }
        for o in &stands.outdated {
            let from = if o.from.is_empty() { "-" } else { o.from.as_str() };
            lines.push(format!("update\t{}\t{}\t{}\t{}\t{}", o.name, from, o.to, o.bytes, o.what));
        }
        drop(stands);
        files::say("packages", &lines);
    }

    fn set(&self, state: &str) {
        if let Ok(mut stands) = self.0.lock() {
            stands.state = state.to_string();
        }
        self.say();
    }

    fn busy(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.state == "checking" || s.state == "installing")
    }

    pub fn ask(&self, rest: &str) {
        if self.busy() {
            return;
        }
        if !Path::new(PKG).exists() || !Path::new(SYSTEM).is_dir() {
            self.set("failed Programs can be updated once Saule Linux is installed.");
            return;
        }
        let mut words = rest.split_whitespace();
        match words.next() {
            Some("check") => {
                self.set("checking");
                let this = self.clone();
                std::thread::spawn(move || this.check());
            }
            Some("upgrade") => {
                let known: Vec<String> = self
                    .0
                    .lock()
                    .map(|s| s.outdated.iter().map(|o| o.name.clone()).collect())
                    .unwrap_or_default();
                let names: Vec<String> = words
                    .filter(|n| is_name(n) && known.iter().any(|k| k == n))
                    .map(str::to_string)
                    .collect();
                if names.is_empty() {
                    return;
                }
                self.set("installing");
                let this = self.clone();
                std::thread::spawn(move || this.upgrade(&names));
            }
            _ => {}
        }
    }

    /// The archive's lists read again, then what is out of date.
    fn check(&self) {
        if let Err(why) = pkg(&["update"]) {
            self.set(&format!("failed Couldn't check for updates. {why}"));
            return;
        }
        self.list_outdated();
    }

    fn list_outdated(&self) {
        match pkg(&["outdated"]) {
            Ok(said) => {
                if let Ok(mut stands) = self.0.lock() {
                    stands.outdated = parse(&said);
                    stands.checked = lists_read();
                    stands.state = "idle".into();
                }
                self.say();
            }
            Err(why) => self.set(&format!("failed Couldn't check for updates. {why}")),
        }
    }

    fn upgrade(&self, names: &[String]) {
        let result = self.follow(names);
        if let Ok(mut stands) = self.0.lock() {
            stands.doing.clear();
        }
        self.list_outdated();
        if let Err(why) = result {
            self.set(&format!("failed The updates couldn't be installed. {why}"));
        }
    }
}

impl Packages {
    /// `pkg upgrade` of `names`, its progress told as it comes; said on
    /// at most five times a second, and at once when it moves to another
    /// package or stage.
    fn follow(&self, names: &[String]) -> Result<(), String> {
        let mut child = background(PKG)
            .args(["upgrade", "-y", "--progress"])
            .args(names)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut said_at = Instant::now() - Duration::from_secs(1);
        let mut said_step = String::new();
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let Some(doing) = line.strip_prefix("progress ") else {
                    continue;
                };
                let step: String = doing.split(' ').take(3).collect::<Vec<_>>().join(" ");
                if let Ok(mut stands) = self.0.lock() {
                    stands.doing = doing.to_string();
                }
                if step != said_step || said_at.elapsed() >= Duration::from_millis(200) {
                    self.say();
                    said_at = Instant::now();
                    said_step = step;
                }
            }
        }
        let mut complaint = String::new();
        if let Some(mut err) = child.stderr.take() {
            let _ = err.read_to_string(&mut complaint);
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            return Ok(());
        }
        let why = complaint.lines().last().unwrap_or("").trim().trim_start_matches("pkg: ");
        Err(sentence(why))
    }
}

/// pkg's output, or the last thing it said went wrong.
fn pkg(arguments: &[&str]) -> Result<String, String> {
    let output = background(PKG)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&output.stderr);
    let why = said.lines().last().unwrap_or("").trim().trim_start_matches("pkg: ");
    Err(sentence(why))
}

/// pkg's words as a sentence: begun with a capital, ended with a stop.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with('.') {
        out.push('.');
    }
    out
}

/// `pkg outdated`'s lines.
fn parse(text: &str) -> Vec<Outdated> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 4 || !is_name(fields[0]) {
                return None;
            }
            Some(Outdated {
                name: fields[0].to_string(),
                from: fields[1].to_string(),
                to: fields[2].to_string(),
                bytes: fields[3].parse().unwrap_or(0),
                what: fields.get(4).unwrap_or(&"").to_string(),
            })
        })
        .collect()
}

/// Whether `text` could be a Debian package's name: lower-case letters,
/// digits, `+`, `-` and `.`, beginning with a letter or digit.
fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c))
        && text.len() <= 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_s_list_is_read_a_package_a_line() {
        let said = "bluez\t5.83-1\t5.84-1\t1203344\tBluetooth tools and daemons\nbad name\t1\t2\t3\tx\nlibc6\t2.42-1\t2.42-2\t3000000\n";
        let found = parse(said);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].name, "bluez");
        assert!(lists(&found, "bluez") && !lists(&found, "blue"));
        assert!(!lists(&parse("libnew\t\t1.0\t10\tx\n"), "libnew"));
        assert_eq!(found[0].to, "5.84-1");
        assert_eq!(found[0].bytes, 1_203_344);
        assert_eq!(found[1].what, "");
    }

    #[test]
    fn only_a_package_s_name_is_handed_to_pkg() {
        assert!(is_name("libgstreamer1.0-0"));
        assert!(is_name("g++"));
        assert!(!is_name("-y"));
        assert!(!is_name("--root"));
        assert!(!is_name("a b"));
        assert!(!is_name("Bluez"));
        assert!(!is_name(""));
    }

    #[test]
    fn pkg_s_complaint_reads_as_a_sentence() {
        assert_eq!(sentence("could not reach the archive"), "Could not reach the archive.");
        assert_eq!(sentence(""), "");
    }
}

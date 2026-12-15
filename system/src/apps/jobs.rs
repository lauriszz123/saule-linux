//! What was asked of the apps, each a job of its own: as many as are
//! asked for at once, each on its own thread. Flathub's download side by
//! side, a few at a time (SLOTS); pkg's go one after another (it writes
//! one list of what is installed), waiting their turn meanwhile.
//!
//! Each says how far it is, in `apps`:
//!
//!   job\tID\tPHASE\tPERCENT   waiting | downloading | installing |
//!                             removing, and how much of it is done
//!
//! An app being installed is known by the id it will have
//! (`flatpak:ID`, `deb:PACKAGE`, `file:PATH`).

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex};

use super::{keep, App, Apps, PKG};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Waiting,
    Downloading,
    Installing,
    Removing,
}

impl Phase {
    pub fn word(self) -> &'static str {
        match self {
            Phase::Waiting => "waiting",
            Phase::Downloading => "downloading",
            Phase::Installing => "installing",
            Phase::Removing => "removing",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: String,
    pub phase: Phase,
    pub percent: u32,
}

/// How many of Flathub's apps download at once.
const SLOTS: u32 = 3;
static TAKEN: Mutex<u32> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

/// One of Flathub's slots, given back when dropped.
pub(super) struct Slot;

impl Slot {
    pub(super) fn take() -> Slot {
        let mut taken = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
        while *taken >= SLOTS {
            taken = FREED.wait(taken).unwrap_or_else(|e| e.into_inner());
        }
        *taken += 1;
        Slot
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut taken = TAKEN.lock().unwrap_or_else(|e| e.into_inner());
        *taken = taken.saturating_sub(1);
        FREED.notify_one();
    }
}

impl Apps {
    /// `work` done for `id` on a thread of its own, the apps it made
    /// added once it is done; false where `id` has a job already.
    pub(super) fn run(
        &self,
        id: String,
        phase: Phase,
        work: impl FnOnce(&Apps, &str) -> Result<Vec<App>, String> + Send + 'static,
    ) -> bool {
        let Ok(mut stands) = self.0.lock() else {
            return false;
        };
        if stands.jobs.iter().any(|j| j.id == id) {
            return false;
        }
        stands.jobs.push(Job {
            id: id.clone(),
            phase,
            percent: 0,
        });
        // A failure said is old news once something else is asked.
        if stands.state.starts_with("failed") {
            stands.state = "idle".into();
        }
        drop(stands);
        self.say();
        let this = self.clone();
        std::thread::spawn(move || {
            let result = work(&this, &id);
            this.finish(&id, result);
        });
        true
    }

    /// How job `id` goes.
    pub(super) fn progress(&self, id: &str, phase: Phase, percent: u32) {
        let changed = self.0.lock().is_ok_and(|mut stands| {
            match stands.jobs.iter_mut().find(|j| j.id == id) {
                Some(job) if job.phase != phase || job.percent != percent => {
                    job.phase = phase;
                    job.percent = percent.min(100);
                    true
                }
                _ => false,
            }
        });
        if changed {
            self.say();
        }
    }

    fn finish(&self, id: &str, result: Result<Vec<App>, String>) {
        if let Ok(mut stands) = self.0.lock() {
            stands.jobs.retain(|j| j.id != id);
            match result {
                Ok(new) => {
                    if !new.is_empty() {
                        for app in new {
                            stands.apps.retain(|a| a.entry != app.entry);
                            stands.apps.push(app);
                        }
                        keep(&stands.apps);
                    }
                }
                Err(why) => {
                    eprintln!("saule-system: {id}: {why}");
                    stands.state = format!("failed {why}");
                }
            }
        }
        self.say();
    }

    /// pkg run with `args`, as job `job` (how far it is told, from
    /// pkg's `--progress` lines), when no other pkg runs.
    pub(super) fn follow(&self, args: &[&str], job: Option<&str>) -> Result<(), String> {
        // One pkg at a time: the plugins added at the start and an app
        // asked for meanwhile would write the same lists.
        static ONE: Mutex<()> = Mutex::new(());
        let _turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let installing = args.first() == Some(&"install") || args.first() == Some(&"upgrade");
        if let (Some(id), true) = (job, installing) {
            self.progress(id, Phase::Downloading, 0);
        }
        let mut command = Command::new(PKG);
        command.args(args);
        if installing && job.is_some() {
            command.arg("--progress");
        }
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut stderr = child.stderr.take();
        let errors_read = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(err) = stderr.as_mut() {
                let _ = err.read_to_string(&mut text);
            }
            text
        });
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let (Some(id), Some((phase, percent))) = (job, pkg_progress(&line)) {
                    self.progress(id, phase, percent);
                }
            }
        }
        let errors = errors_read.join().unwrap_or_default();
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(errors
                .lines()
                .last()
                .unwrap_or("")
                .trim_start_matches("pkg: ")
                .to_string())
        }
    }
}

/// `progress downloading 3 12 vlc 40 27`: downloading, 27% of all of it.
pub fn pkg_progress(line: &str) -> Option<(Phase, u32)> {
    let words: Vec<&str> = line.strip_prefix("progress ")?.split(' ').collect();
    let phase = match *words.first()? {
        "downloading" | "preparing" => Phase::Downloading,
        "installing" | "finishing" => Phase::Installing,
        _ => return None,
    };
    Some((phase, words.last()?.parse().ok()?))
}

/// How far one of Flatpak's lines says it is, over everything it
/// installs: `Installing 2/6… ███▏ 31%` is the second of six, a third
/// through; one thing to install says only `Installing… 31%`. A step
/// done (100%) is being put in place.
pub fn flatpak_progress(line: &str) -> Option<(Phase, u32)> {
    let rest = ["Installing", "Updating"]
        .iter()
        .find_map(|w| line.trim_start().strip_prefix(w))?;
    // `2/6…` where it says, at the start; else one of one.
    let lead = rest.trim_start();
    let digits: String = lead.chars().take_while(char::is_ascii_digit).collect();
    let (step, count) = match lead[digits.len()..].strip_prefix('/') {
        Some(after) if !digits.is_empty() => {
            let count: String = after.chars().take_while(char::is_ascii_digit).collect();
            (digits.parse::<u32>().ok()?, count.parse::<u32>().ok()?)
        }
        _ => (1, 1),
    };
    // The speed may come after it: `31%  2.1 MB/s`.
    let percent: u32 = rest
        .split_whitespace()
        .filter_map(|w| w.strip_suffix('%')?.parse().ok())
        .next_back()?;
    if step == 0 || count == 0 || step > count {
        return None;
    }
    let all = ((step - 1) * 100 + percent.min(100)) / count;
    let phase = if percent >= 100 {
        Phase::Installing
    } else {
        Phase::Downloading
    };
    Some((phase, all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkg_s_progress_is_read() {
        assert_eq!(
            pkg_progress("progress downloading 3 12 vlc 40 27"),
            Some((Phase::Downloading, 27))
        );
        assert_eq!(
            pkg_progress("progress installing 12 12 vlc 0 100"),
            Some((Phase::Installing, 100))
        );
        assert_eq!(pkg_progress("(3/12) vlc 3.0.21"), None);
    }

    #[test]
    fn flatpak_s_progress_is_read_over_everything_it_installs() {
        assert_eq!(
            flatpak_progress("Installing 2/4… ███████▏             50%"),
            Some((Phase::Downloading, 37))
        );
        assert_eq!(
            flatpak_progress("Installing 4/4… ████████████████████ 100%"),
            Some((Phase::Installing, 100))
        );
        assert_eq!(
            flatpak_progress("Installing…                        0%  0 bytes/s"),
            Some((Phase::Downloading, 0))
        );
        assert_eq!(
            flatpak_progress("Installing 1/2… ██▏   12%  2.1 MB/s"),
            Some((Phase::Downloading, 6))
        );
        assert_eq!(
            flatpak_progress("Installing… ███████▏               31%"),
            Some((Phase::Downloading, 31))
        );
        assert_eq!(flatpak_progress("Looking for matches…"), None);
        assert_eq!(
            flatpak_progress("Installing app/org.gimp.GIMP/x86_64/stable"),
            None
        );
    }

    #[test]
    fn a_slot_is_given_back() {
        let first = Slot::take();
        drop(first);
        let again: Vec<Slot> = (0..SLOTS).map(|_| Slot::take()).collect();
        assert_eq!(*TAKEN.lock().unwrap(), SLOTS);
        drop(again);
        assert_eq!(*TAKEN.lock().unwrap(), 0);
    }
}

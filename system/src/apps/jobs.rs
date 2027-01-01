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
        let package = result.as_ref().is_ok_and(|new| new.iter().any(|app| app.id.starts_with("deb:")));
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
        if package {
            self.find_still();
        }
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

/// How far Flatpak is with everything it installs, by the lines it
/// writes. It lists the parts first, each with the most there is of it to
/// download (`1.  org.gnome.Platform  51  i  flathub  < 435.0 MB`), then
/// says which it is on and how much of it there is: `Installing 2/6…
/// ███▏ 31%`; with one part only `Installing… 31%`. Each part counts for
/// its size: by their number alone, a runtime of 400 MB moved it as
/// little as a font.
#[derive(Default)]
pub struct FlatpakProgress {
    sizes: Vec<f64>,
    /// The most it has said: it never goes back.
    most: u32,
}

/// What is downloaded of a part with every language, only the person's,
/// against the size it is listed at.
const LANGUAGES: f64 = 0.02;

impl FlatpakProgress {
    /// What `line` says of it all, if anything. Downloading until the last
    /// part is there and being put in place.
    pub fn line(&mut self, line: &str) -> Option<(Phase, u32)> {
        if let Some((number, size)) = part_listed(line) {
            // The list again from its start is another list.
            if number == 1 {
                self.sizes.clear();
            }
            if number == self.sizes.len() + 1 {
                self.sizes.push(size);
            }
            return None;
        }
        let (step, count, percent) = step_said(line)?;
        let here = f64::from(percent.min(100)) / 100.0;
        let total: f64 = self.sizes.iter().sum();
        let done = if self.sizes.len() == count && total > 0.0 {
            (self.sizes[..step - 1].iter().sum::<f64>() + self.sizes[step - 1] * here) / total
        } else {
            ((step - 1) as f64 + here) / count as f64
        };
        self.most = self.most.max((done * 100.0 + 1e-6) as u32).min(100);
        if step == count && percent >= 100 {
            Some((Phase::Installing, 100))
        } else {
            Some((Phase::Downloading, self.most.min(99)))
        }
    }
}

/// A part in Flatpak's list, its number and its bytes, the columns
/// between tabs.
fn part_listed(line: &str) -> Option<(usize, f64)> {
    let columns: Vec<&str> = line.split('\t').map(str::trim).collect();
    let number = columns.first()?.strip_suffix('.')?.parse().ok()?;
    let name = columns.get(2)?;
    // `< 435.0 MB`, with a space that does not break; `(partial)` after it
    // for some.
    let size = columns.iter().skip(3).find_map(|c| c.strip_prefix('<'))?;
    let mut words = size.split(|c: char| c.is_whitespace() || c == '\u{a0}').filter(|w| !w.is_empty());
    let amount: f64 = words.next()?.replace(',', ".").parse().ok()?;
    let unit = match words.next()? {
        "GB" => 1e9,
        "MB" => 1e6,
        "kB" | "KB" => 1e3,
        _ => 1.0,
    };
    let share = if name.ends_with(".Locale") { LANGUAGES } else { 1.0 };
    Some((number, amount * unit * share))
}

/// Which part of how many a line is about, and how much of it there is.
fn step_said(line: &str) -> Option<(usize, usize, u32)> {
    let rest = ["Installing", "Updating"]
        .iter()
        .find_map(|w| line.trim_start().strip_prefix(w))?;
    // `2/6…` where it says, at the start; else one of one.
    let lead = rest.trim_start();
    let digits: String = lead.chars().take_while(char::is_ascii_digit).collect();
    let (step, count) = match lead[digits.len()..].strip_prefix('/') {
        Some(after) if !digits.is_empty() => {
            let count: String = after.chars().take_while(char::is_ascii_digit).collect();
            (digits.parse::<usize>().ok()?, count.parse::<usize>().ok()?)
        }
        _ => (1, 1),
    };
    // The speed may come after it: `31%  2.1 MB/s`.
    let percent: u32 = rest
        .split_whitespace()
        .filter_map(|w| w.strip_suffix('%')?.parse().ok())
        .next_back()?;
    (step > 0 && step <= count).then_some((step, count, percent))
}

/// What a program writes, told a line at a time as it comes, a line ending
/// in a newline or a carriage return: Flatpak draws over its line with
/// carriage returns in a terminal, and writes lines to anything else. Read
/// up to carriage returns alone, all of it came when it was over.
pub fn lines_as_they_come(mut from: impl Read, mut each: impl FnMut(&str)) {
    let mut line = Vec::new();
    let mut some = [0u8; 4096];
    loop {
        let read = match from.read(&mut some) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        for &byte in &some[..read] {
            if byte == b'\n' || byte == b'\r' {
                if !line.is_empty() {
                    each(&String::from_utf8_lossy(&line));
                    line.clear();
                }
            } else {
                line.push(byte);
            }
        }
    }
    if !line.is_empty() {
        each(&String::from_utf8_lossy(&line));
    }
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

    fn said(progress: &mut FlatpakProgress, line: &str) -> Option<(Phase, u32)> {
        progress.line(line)
    }

    #[test]
    fn flatpak_s_progress_is_read_over_everything_it_installs() {
        let mut p = FlatpakProgress::default();
        assert_eq!(said(&mut p, "Installing 1/4… ██▏   12%  2.1 MB/s"), Some((Phase::Downloading, 3)));
        assert_eq!(said(&mut p, "Installing 2/4… ███████▏             50%"), Some((Phase::Downloading, 37)));
        assert_eq!(said(&mut p, "Installing 2/4… ███████▏            100%"), Some((Phase::Downloading, 50)));
        assert_eq!(said(&mut p, "Installing 4/4… ████████████████████ 100%"), Some((Phase::Installing, 100)));
        // One thing alone.
        let mut p = FlatpakProgress::default();
        assert_eq!(said(&mut p, "Installing…                        0%  0 bytes/s"), Some((Phase::Downloading, 0)));
        assert_eq!(said(&mut p, "Installing… ███████▏               31%"), Some((Phase::Downloading, 31)));
        assert_eq!(said(&mut p, "Looking for matches…"), None);
        assert_eq!(said(&mut p, "Installing app/org.gimp.GIMP/x86_64/stable"), None);
        assert_eq!(said(&mut p, "Installing 1/5…"), None);
    }

    #[test]
    fn a_part_counts_for_its_size() {
        let mut p = FlatpakProgress::default();
        for line in [
            " 1.\t   \torg.freedesktop.Platform.codecs-extra\t26.08-extra\ti\tflathub\t< 100.0\u{a0}MB",
            " 2.\t   \torg.gnome.Platform.Locale\t51\ti\tflathub\t< 500.0\u{a0}MB (partial)",
            " 3.\t   \torg.gnome.Platform\t51\ti\tflathub\t< 0.8\u{a0}GB",
            " 4.\t   \torg.gnome.Calculator\tstable\ti\tflathub\t< 90000.0\u{a0}kB",
        ] {
            assert_eq!(said(&mut p, line), None);
        }
        // 100, 10 (a language or two of 500), 800 and 90 MB: 1000 in all.
        assert_eq!(said(&mut p, "Installing 1/4… █ 50%  8.1 MB/s  00:06"), Some((Phase::Downloading, 5)));
        assert_eq!(said(&mut p, "Installing 3/4…  0%"), Some((Phase::Downloading, 11)));
        assert_eq!(said(&mut p, "Installing 3/4… █ 50%"), Some((Phase::Downloading, 51)));
        // Never back.
        assert_eq!(said(&mut p, "Installing 3/4… █ 40%"), Some((Phase::Downloading, 51)));
        assert_eq!(said(&mut p, "Installing 4/4… █ 100%"), Some((Phase::Installing, 100)));
    }

    /// Gives what it holds a piece at a time, and says how much of it was
    /// asked for by then.
    struct Pieces(Vec<&'static str>, std::rc::Rc<std::cell::Cell<usize>>);

    impl Read for Pieces {
        fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let piece = self.0.remove(0).as_bytes();
            self.1.set(self.1.get() + 1);
            into[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    #[test]
    fn a_line_is_told_as_it_comes_whichever_way_it_ends() {
        let given = std::rc::Rc::new(std::cell::Cell::new(0));
        let mut told = Vec::new();
        let pieces = Pieces(vec!["Installing 1/2… 1", "0%\nInstalling 1/2… 20%\r", "\nDone"], given.clone());
        lines_as_they_come(pieces, |line| told.push((given.get(), line.to_string())));
        assert_eq!(
            told,
            vec![
                (2, "Installing 1/2… 10%".to_string()),
                (2, "Installing 1/2… 20%".to_string()),
                (3, "Done".to_string()),
            ]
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

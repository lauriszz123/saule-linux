//! Apps with nothing left on the screen are ended, as an iPad's are.
//!
//! A Linux app whose last window has closed is meant to quit, and most
//! do. Some go on without a window: GNOME Web, swiped away in the app
//! switcher, closed its window and kept compiling its ad-block lists on
//! a whole core, with half the memory, where nothing showed it was still
//! there. Here every app that has had a window is watched by its process:
//! once it has none, it has a moment to end by itself (`ASKED` after the
//! window manager asked its window to close, `LEFT` when it closed it on
//! its own), and is then told to end (SIGTERM), it and every process it
//! started (a browser's page and network processes); what is still there
//! `FORCED` later is stopped (SIGKILL).
//!
//! A launcher of games is not such an app: TLauncher closes its window as
//! it starts Minecraft, which loads for longer than an app has to end, and
//! went down with it. So an app is left alone while anything it started has
//! a window; and one that closed its last window itself, having started
//! something as it did, is left while that loads (`LOADING` at most). An
//! app with an item in the bar (`tray.rs`) is still on the screen: a chat
//! that goes on listening with its window closed is meant to, and is
//! brought back or ended from there.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long an app has to end after its window was asked to close.
const ASKED: Duration = Duration::from_secs(3);
/// How long an app that closed its last window itself has to end.
const LEFT: Duration = Duration::from_secs(10);
/// How long after being told to end it is stopped.
const FORCED: Duration = Duration::from_secs(3);
/// How long what an app started as its window went has to show one of its
/// own: a game with many mods takes minutes.
const LOADING: Duration = Duration::from_secs(600);
/// How long before its window went an app may have started it.
const BEFORE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Watched {
    /// Since when it has had no window.
    empty: Option<Instant>,
    /// Whether the window manager asked a window of it to close.
    asked: bool,
    /// When it was told to end, and the processes that were told.
    told: Option<(Instant, Vec<i32>)>,
    /// Whether it was said that it is left for what it started.
    left: bool,
}

/// A process, from `/proc/PID/stat`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Process {
    pub(crate) pid: i32,
    parent: i32,
    /// It is a sandbox's (Flatpak's), round what runs in it.
    pub(crate) round: bool,
    /// When it started, in seconds since the computer did.
    started: f64,
}

#[derive(Default)]
pub struct Ending {
    apps: HashMap<i32, Watched>,
}

impl Ending {
    /// The app that is process `pid` has a window. A helper of the bus with
    /// one is no app: the portal goes on being asked for files, settings
    /// and links once its dialog has closed.
    pub fn opened(&mut self, pid: i32) {
        if pid > 1 && !serves(pid) {
            self.apps.entry(pid).or_default();
        }
    }

    /// The window manager asked a window of process `pid` to close.
    pub fn asked(&mut self, pid: i32) {
        if let Some(app) = self.apps.get_mut(&pid) {
            app.asked = true;
        }
    }

    /// Process `pid` is not ended, window or none: it was quit, and answers.
    pub fn leave(&mut self, pid: i32) {
        self.apps.remove(&pid);
    }

    /// Whether an app has no window (`showing` is those that have), and is
    /// to be looked at again soon.
    pub fn waits(&self, showing: &[i32]) -> bool {
        self.apps.iter().any(|(pid, app)| app.told.is_some() || !showing.contains(pid))
    }

    /// Every second or so: `showing` is the processes with a window now,
    /// `items` those with an item in the bar, `quits` those that are being
    /// quit (`quitting.rs`).
    pub fn check(&mut self, showing: &[i32], items: &[i32], quits: &[i32]) {
        let now = Instant::now();
        // Read once, and only with an app that has no window.
        let mut running: Option<Vec<Process>> = None;
        self.apps.retain(|&pid, app| {
            if quits.contains(&pid) {
                return true;
            }
            if let Some((when, tree)) = &app.told {
                if now.duration_since(*when) >= FORCED {
                    for &each in tree {
                        if alive(each) {
                            // SAFETY: a plain system call.
                            unsafe { libc::kill(each, libc::SIGKILL) };
                        }
                    }
                    return false;
                }
                return true;
            }
            if !alive(pid) {
                return false;
            }
            if showing.contains(&pid) {
                app.empty = None;
                app.asked = false;
                app.left = false;
                return true;
            }
            let running = running.get_or_insert_with(processes);
            let tree = tree_from(pid, running);
            let item = |of: &i32| tree.contains(of) || beside(*of, pid, running);
            if tree.iter().any(|each| showing.contains(each)) || items.iter().any(item) {
                app.empty = None;
                return true;
            }
            let since = *app.empty.get_or_insert(now);
            let grace = if app.asked { ASKED } else { LEFT };
            let gone = now.duration_since(since);
            if gone >= grace {
                let new = started_since(&tree, running, gone + BEFORE, since_start());
                if let (false, true, Some(new)) = (app.asked, gone < LOADING, new) {
                    if !app.left {
                        app.left = true;
                        eprintln!("saule-wayland: process {pid} has no window left, and has just started {new}: left while that loads");
                    }
                    return true;
                }
                eprintln!("saule-wayland: process {pid} has no window left: ended, with {} more", tree.len() - 1);
                for &each in &tree {
                    // SAFETY: a plain system call.
                    unsafe { libc::kill(each, libc::SIGTERM) };
                }
                app.told = Some((now, tree));
            }
            true
        });
    }
}

/// Whether process `pid` is one the message bus started to serve all apps.
fn serves(pid: i32) -> bool {
    let program = std::fs::read_link(format!("/proc/{pid}/exe")).unwrap_or_default();
    let stat = |pid: i32| std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let parent = process_in(pid, &stat(pid), 1.0).map(|process| stat(process.parent));
    is_helper(&program, &parent.unwrap_or_default())
}

/// `program` lies where no app does, among those other programs start, and
/// the bus started it (`parent` is from `/proc/PID/stat`): an app the bus
/// starts, as GNOME's are, is in /usr/bin.
fn is_helper(program: &Path, parent: &str) -> bool {
    program.iter().any(|folder| folder == "libexec") && parent.contains("(dbus-daemon)")
}

pub(crate) fn alive(pid: i32) -> bool {
    std::fs::metadata(format!("/proc/{pid}")).is_ok()
}

/// How long the computer has been on, in seconds, as processes' starts are
/// counted (the time it slept with it).
fn since_start() -> f64 {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a plain system call, given a place for what it says.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    time.tv_sec as f64 + time.tv_nsec as f64 / 1e9
}

/// Every process running.
pub(crate) fn processes() -> Vec<Process> {
    // SAFETY: a plain system call.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
            continue;
        };
        let stat = std::fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        found.extend(process_in(pid, &stat, ticks));
    }
    found
}

/// What `/proc/PID/stat` says, after the name in brackets, which may hold
/// spaces: the state, the parent and, 20th, the start in `ticks` a second.
/// None for one that has ended and is only still listed.
fn process_in(pid: i32, stat: &str, ticks: f64) -> Option<Process> {
    let end = stat.rfind(')')?;
    let round = stat[..end].ends_with("(bwrap");
    let mut after = stat[end + 1..].split_whitespace();
    if matches!(after.next()?, "Z" | "X") {
        return None;
    }
    let parent = after.next()?.parse().ok()?;
    let started = after.nth(17)?.parse::<f64>().ok()? / ticks;
    Some(Process { pid, parent, round, started })
}

/// The process of `tree`, under its first, that started within the last
/// `within`, if any did.
fn started_since(tree: &[i32], running: &[Process], within: Duration, now: f64) -> Option<i32> {
    running
        .iter()
        .find(|each| tree[1..].contains(&each.pid) && now - each.started <= within.as_secs_f64())
        .map(|each| each.pid)
}

/// The sandbox `pid` is in, else itself: what speaks for a Flatpak app on
/// the bus is another process than the app, beside it in there.
pub(crate) fn whole(pid: i32, running: &[Process]) -> i32 {
    let mut top = pid;
    let mut at = pid;
    while let Some(parent) = running.iter().find(|p| p.pid == at).and_then(|p| running.iter().find(|q| q.pid == p.parent)) {
        if parent.round {
            top = parent.pid;
        }
        at = parent.pid;
    }
    top
}

/// Whether `item` speaks on the bus for `pid`, beside it in a sandbox: under
/// the same one, or, started apart from it as Flatpak does, marked with the
/// same number of it.
pub(crate) fn beside(item: i32, pid: i32, running: &[Process]) -> bool {
    tree_from(whole(item, running), running).contains(&pid)
        || sandbox(item, running, &info_of).is_some_and(|number| sandbox(pid, running, &info_of) == Some(number))
}

/// What a sandbox says of itself to what runs in it, as `pid` sees it.
fn info_of(pid: i32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info")).ok()
}

/// The number of the sandbox `pid` is in, by what it or what is over it
/// sees there: one in the sandbox of another (Steam's helper's) may not see
/// it itself.
fn sandbox(pid: i32, running: &[Process], info: &dyn Fn(i32) -> Option<String>) -> Option<String> {
    let mut at = pid;
    // No deeper than any is: two lists read apart could go round.
    for _ in 0..64 {
        let said = info(at);
        if let Some(number) = said.as_deref().and_then(|text| text.lines().find_map(|line| line.strip_prefix("instance-id="))) {
            return Some(number.trim().to_string());
        }
        at = running.iter().find(|each| each.pid == at).map(|each| each.parent).filter(|&parent| parent > 1)?;
    }
    None
}

/// `pid` and every process under it.
pub(crate) fn tree_from(pid: i32, running: &[Process]) -> Vec<i32> {
    let mut tree = vec![pid];
    let mut at = 0;
    while at < tree.len() {
        let above = tree[at];
        for each in running {
            if each.parent == above && !tree.contains(&each.pid) {
                tree.push(each.pid);
            }
        }
        at += 1;
    }
    tree
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_is_read_past_a_name_with_spaces() {
        let stat = "597 (WebKit Web) S 596 597 1 0 -1 4194560 1 0 0 0 5 2 0 0 20 0 9 0 12345 1000 200";
        assert_eq!(process_in(597, stat, 100.0), Some(Process { pid: 597, parent: 596, round: false, started: 123.45 }));
        assert_eq!(process_in(597, &stat.replace(") S", ") Z"), 100.0), None);
        // This one, as the system says it: started before now, not long ago.
        let me = std::process::id() as i32;
        let mine = processes().into_iter().find(|each| each.pid == me).unwrap();
        let age = since_start() - mine.started;
        assert!((-0.1..600.0).contains(&age), "{age}");
    }

    #[test]
    fn the_tree_is_the_process_and_all_under_it() {
        // epiphany 551 → bwrap 595 → bwrap 596 → web process 597; 566 the
        // network process; 700 someone else's.
        let running = [(595, 551), (596, 595), (597, 596), (566, 551), (700, 142), (551, 142)]
            .map(|(pid, parent)| Process { pid, parent, round: false, started: 0.0 });
        let mut tree = tree_from(551, &running);
        tree.sort();
        assert_eq!(tree, vec![551, 566, 595, 596, 597]);
    }

    #[test]
    fn a_helper_of_the_bus_is_no_app() {
        let (bus, shell) = ("137 (dbus-daemon) S 1 137", "137 (sh) S 1 137");
        assert!(is_helper(Path::new("/usr/libexec/xdg-desktop-portal-gtk"), bus));
        assert!(!is_helper(Path::new("/usr/bin/gnome-calculator"), bus));
        assert!(!is_helper(Path::new("/usr/libexec/some-app"), shell));
    }

    #[test]
    fn an_app_with_a_window_is_left_alone() {
        let mut ending = Ending::default();
        let me = std::process::id() as i32;
        ending.opened(me);
        ending.check(&[me], &[], &[]);
        assert!(ending.apps[&me].empty.is_none());
        ending.check(&[], &[], &[]);
        assert!(ending.apps[&me].empty.is_some());
        assert!(ending.apps[&me].told.is_none());
    }

    /// A launcher, and the game it started: a shell waiting for a `sleep`.
    fn launcher() -> (std::process::Child, i32, i32) {
        let shell = std::process::Command::new("sh").args(["-c", "sleep 60 & wait"]).spawn().unwrap();
        let pid = shell.id() as i32;
        for _ in 0..200 {
            if let Some(game) = processes().iter().find(|each| each.parent == pid) {
                return (shell, pid, game.pid);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the shell started nothing");
    }

    /// `pid` watched, its last window gone for `gone`.
    fn windowless(pid: i32, gone: Duration) -> Ending {
        let mut ending = Ending::default();
        ending.opened(pid);
        ending.apps.get_mut(&pid).unwrap().empty = Instant::now().checked_sub(gone);
        ending
    }

    #[test]
    fn a_launcher_that_hides_is_left_with_the_game_it_started() {
        let (mut shell, pid, game) = launcher();
        // Loading, past the time an app has to end: both are left.
        let mut ending = windowless(pid, LEFT + Duration::from_secs(1));
        ending.check(&[], &[], &[]);
        assert!(ending.apps[&pid].told.is_none());
        assert!(alive(pid) && alive(game));
        // The game on the screen, however long: the launcher counts as there,
        // closed by hand or not.
        ending = windowless(pid, LOADING * 2);
        ending.asked(pid);
        ending.check(&[game], &[], &[]);
        assert!(ending.apps[&pid].told.is_none());
        assert!(ending.apps[&pid].empty.is_none());
        // Closed by hand with nothing on the screen: ended, with all of it.
        ending = windowless(pid, ASKED);
        ending.asked(pid);
        ending.check(&[], &[], &[]);
        assert_eq!(ending.apps[&pid].told.as_ref().unwrap().1, vec![pid, game]);
        let _ = shell.wait();
    }

    #[test]
    fn an_app_that_goes_on_by_itself_is_ended() {
        let (mut shell, pid, game) = launcher();
        // What it started, it started long before its window went.
        let running = [
            Process { pid, parent: 1, round: false, started: 10.0 },
            Process { pid: game, parent: pid, round: false, started: 20.0 },
        ];
        assert_eq!(started_since(&[pid, game], &running, LEFT + BEFORE, 100.0), None);
        assert_eq!(started_since(&[pid, game], &running, LEFT + BEFORE, 30.0), Some(game));
        // And nothing that never shows a window is left for good.
        let mut ending = windowless(pid, LOADING);
        ending.check(&[], &[], &[]);
        assert!(ending.apps[&pid].told.is_some());
        let _ = shell.wait();
    }

    /// Flatpak's: the app is process 12, and 21 speaks for it on the bus.
    #[test]
    fn what_speaks_for_a_sandbox_is_of_its_app() {
        let process = |pid, parent, round| Process { pid, parent, round, started: 0.0 };
        let running = [process(2, 1, false), process(10, 2, true), process(11, 10, true), process(12, 11, false), process(20, 10, true), process(21, 20, false), process(30, 2, false)];
        assert_eq!(whole(21, &running), 10);
        assert!(tree_from(whole(21, &running), &running).contains(&12));
        assert_eq!(whole(30, &running), 30);
        let said = "12 (bwrap) S 11 1 1 0 -1 4194560 1 0 0 0 5 2 0 0 20 0 9 0 12345 1000 200";
        assert!(process_in(12, said, 100.0).unwrap().round);
    }

    /// Steam's: its window is of process 15, in a sandbox within Flatpak's,
    /// and 21, started apart from both, speaks for it on the bus.
    #[test]
    fn what_speaks_for_a_sandbox_from_outside_it_is_known_by_its_number() {
        let process = |pid, parent, round| Process { pid, parent, round, started: 0.0 };
        let running = [
            process(10, 2, true),
            process(11, 10, true),
            process(12, 11, false),
            process(14, 12, true),
            process(15, 14, false),
            process(20, 1, true),
            process(21, 20, false),
            process(30, 1, true),
            process(31, 30, false),
        ];
        assert!(!tree_from(whole(21, &running), &running).contains(&15));
        let info = |pid| match pid {
            11 | 12 | 21 => Some("[Instance]\ninstance-id=1717438609\nbranch=stable\n".to_string()),
            31 => Some("[Instance]\ninstance-id=42\n".to_string()),
            _ => None,
        };
        assert_eq!(sandbox(15, &running, &info).as_deref(), Some("1717438609"));
        assert_eq!(sandbox(21, &running, &info), sandbox(15, &running, &info));
        assert_ne!(sandbox(31, &running, &info), sandbox(15, &running, &info));
        assert_eq!(sandbox(2, &running, &info), None);
    }
}

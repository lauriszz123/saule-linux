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
//! something as it did, is left while that loads (`LOADING` at most).

use std::collections::HashMap;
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
struct Process {
    pid: i32,
    parent: i32,
    /// When it started, in seconds since the computer did.
    started: f64,
}

#[derive(Default)]
pub struct Ending {
    apps: HashMap<i32, Watched>,
}

impl Ending {
    /// The app that is process `pid` has a window.
    pub fn opened(&mut self, pid: i32) {
        if pid > 1 {
            self.apps.entry(pid).or_default();
        }
    }

    /// The window manager asked a window of process `pid` to close.
    pub fn asked(&mut self, pid: i32) {
        if let Some(app) = self.apps.get_mut(&pid) {
            app.asked = true;
        }
    }

    /// Every second or so: `showing` is the processes with a window now.
    pub fn check(&mut self, showing: &[i32]) {
        let now = Instant::now();
        // Read once, and only with an app that has no window.
        let mut running: Option<Vec<Process>> = None;
        self.apps.retain(|&pid, app| {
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
            if tree.iter().any(|each| showing.contains(each)) {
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

fn alive(pid: i32) -> bool {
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
fn processes() -> Vec<Process> {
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
    let mut after = stat[stat.rfind(')')? + 1..].split_whitespace();
    if matches!(after.next()?, "Z" | "X") {
        return None;
    }
    let parent = after.next()?.parse().ok()?;
    let started = after.nth(17)?.parse::<f64>().ok()? / ticks;
    Some(Process { pid, parent, started })
}

/// The process of `tree`, under its first, that started within the last
/// `within`, if any did.
fn started_since(tree: &[i32], running: &[Process], within: Duration, now: f64) -> Option<i32> {
    running
        .iter()
        .find(|each| tree[1..].contains(&each.pid) && now - each.started <= within.as_secs_f64())
        .map(|each| each.pid)
}

/// `pid` and every process under it.
fn tree_from(pid: i32, running: &[Process]) -> Vec<i32> {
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
        assert_eq!(process_in(597, stat, 100.0), Some(Process { pid: 597, parent: 596, started: 123.45 }));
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
            .map(|(pid, parent)| Process { pid, parent, started: 0.0 });
        let mut tree = tree_from(551, &running);
        tree.sort();
        assert_eq!(tree, vec![551, 566, 595, 596, 597]);
    }

    #[test]
    fn an_app_with_a_window_is_left_alone() {
        let mut ending = Ending::default();
        let me = std::process::id() as i32;
        ending.opened(me);
        ending.check(&[me]);
        assert!(ending.apps[&me].empty.is_none());
        ending.check(&[]);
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
        ending.check(&[]);
        assert!(ending.apps[&pid].told.is_none());
        assert!(alive(pid) && alive(game));
        // The game on the screen, however long: the launcher counts as there,
        // closed by hand or not.
        ending = windowless(pid, LOADING * 2);
        ending.asked(pid);
        ending.check(&[game]);
        assert!(ending.apps[&pid].told.is_none());
        assert!(ending.apps[&pid].empty.is_none());
        // Closed by hand with nothing on the screen: ended, with all of it.
        ending = windowless(pid, ASKED);
        ending.asked(pid);
        ending.check(&[]);
        assert_eq!(ending.apps[&pid].told.as_ref().unwrap().1, vec![pid, game]);
        let _ = shell.wait();
    }

    #[test]
    fn an_app_that_goes_on_by_itself_is_ended() {
        let (mut shell, pid, game) = launcher();
        // What it started, it started long before its window went.
        let running = [
            Process { pid, parent: 1, started: 10.0 },
            Process { pid: game, parent: pid, started: 20.0 },
        ];
        assert_eq!(started_since(&[pid, game], &running, LEFT + BEFORE, 100.0), None);
        assert_eq!(started_since(&[pid, game], &running, LEFT + BEFORE, 30.0), Some(game));
        // And nothing that never shows a window is left for good.
        let mut ending = windowless(pid, LOADING);
        ending.check(&[]);
        assert!(ending.apps[&pid].told.is_some());
        let _ = shell.wait();
    }
}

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

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long an app has to end after its window was asked to close.
const ASKED: Duration = Duration::from_secs(3);
/// How long an app that closed its last window itself has to end.
const LEFT: Duration = Duration::from_secs(10);
/// How long after being told to end it is stopped.
const FORCED: Duration = Duration::from_secs(3);

#[derive(Default)]
struct Watched {
    /// Since when it has had no window.
    empty: Option<Instant>,
    /// Whether the window manager asked a window of it to close.
    asked: bool,
    /// When it was told to end, and the processes that were told.
    told: Option<(Instant, Vec<i32>)>,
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
                return true;
            }
            let since = *app.empty.get_or_insert(now);
            let grace = if app.asked { ASKED } else { LEFT };
            if now.duration_since(since) >= grace {
                let tree = tree_of(pid);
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

/// The parent of process `pid`, from `/proc/PID/stat` (after the name in
/// brackets, which may hold spaces: the state, then the parent).
fn parent_of(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parent_in(&stat)
}

fn parent_in(stat: &str) -> Option<i32> {
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(1)?.parse().ok()
}

/// `pid` and every process under it.
fn tree_of(pid: i32) -> Vec<i32> {
    let mut parents: Vec<(i32, i32)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(each) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            if let Some(parent) = parent_of(each) {
                parents.push((each, parent));
            }
        }
    }
    tree_from(pid, &parents)
}

fn tree_from(pid: i32, parents: &[(i32, i32)]) -> Vec<i32> {
    let mut tree = vec![pid];
    let mut at = 0;
    while at < tree.len() {
        let above = tree[at];
        for &(each, parent) in parents {
            if parent == above && !tree.contains(&each) {
                tree.push(each);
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
    fn the_parent_is_read_past_a_name_with_spaces() {
        assert_eq!(parent_in("597 (WebKit Web) S 596 597 1 0"), Some(596));
        assert_eq!(parent_in("551 (epiphany) R 142 551"), Some(142));
    }

    #[test]
    fn the_tree_is_the_process_and_all_under_it() {
        // epiphany 551 → bwrap 595 → bwrap 596 → web process 597; 566 the
        // network process; 700 someone else's.
        let parents = [(595, 551), (596, 595), (597, 596), (566, 551), (700, 142), (551, 142)];
        let mut tree = tree_from(551, &parents);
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
}

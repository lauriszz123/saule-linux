//! Command+Q: the app quits, all its windows and its item in the bar with
//! it, as on a Mac. Closing its windows alone leaves such an app there.
//!
//! An app with one window is asked to close it. One with several is sent
//! its own Ctrl+Q first, by which a browser or an editor has them all again
//! the next time; those that know no such key are asked to close each. An
//! app that asks something is let ask, and what it is answered is what
//! counts: kept open, it was not quit.
//!
//! With no window left, an app that goes on is told to end (SIGTERM), which
//! Electron's, Qt's and GTK's take for quitting, and may ask something yet.
//! So is one that leaves its windows open and asks nothing (Spotify's sign-in,
//! Zoom), `IGNORED` after it was asked to close them; on Wayland only once it
//! has read that, which a busy app does late. What it had started
//! ends with it. What is there `TOLD` later is asked whether it still answers, on Wayland
//! and by its item: if so it is left, and stopped (SIGKILL) only if not.

use std::time::{Duration, Instant};

use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::shell::xdg::ShellClient;

use crate::ending::{alive, processes, tree_from, Process};
use crate::state::{Shell, State};

/// How long its own Ctrl+Q has to do something an app shows.
const KEYED: Duration = Duration::from_secs(2);
/// How long an app has to close its windows or to ask something: a large
/// one on a slow computer takes seconds to show that question, and one told
/// to end before would lose what it was about to ask for.
const IGNORED: Duration = Duration::from_secs(5);
/// How long after a question of its has gone its windows may still close.
const ANSWERED: Duration = Duration::from_secs(3);
/// How long an app with no window has to end by itself: with an item in
/// the bar it is not going to.
const STAYS: Duration = Duration::from_secs(1);
const ENDS: Duration = Duration::from_secs(3);
/// How long after being told to end it is asked whether it answers, and how
/// long it has to.
const TOLD: Duration = Duration::from_secs(5);
const ANSWERS: Duration = Duration::from_secs(3);
/// Not quit by then, it is not going to be: closing its last window much
/// later is only that.
const FORGOTTEN: Duration = Duration::from_secs(60);

/// How much of a window a question in it draws at least. A caret or a line
/// of text is less.
const QUESTION: f64 = 0.02;

enum Step {
    /// Sent its Ctrl+Q.
    Keyed,
    /// Its windows asked to close.
    Asked,
    /// Told to end, and when.
    Told(Instant),
    /// Asked whether it answers.
    Pinged(Instant),
}

pub struct Quit {
    /// The process its windows are of, and the one that is the app: over it,
    /// where that has an item in the bar (Steam's windows are a helper's).
    pid: i32,
    first: i32,
    since: Instant,
    step: Step,
    /// In which seconds of the step it drew more than a caret (`asks_inside`).
    stepped: Instant,
    drew: [bool; SECONDS],
    /// The windows it had, by the display server's.
    had: Vec<u64>,
    /// When it last showed another: a question.
    asking: Option<Instant>,
    /// Since when it has had no window.
    empty: Option<Instant>,
    /// What it had started when it was told to end.
    started: Vec<i32>,
    /// What it is asked by on Wayland whether it is well.
    shell: Option<ShellClient>,
    /// Since it was asked to close its windows, or told to end.
    answered: bool,
}

/// As many as `IGNORED` has.
const SECONDS: usize = IGNORED.as_secs() as usize;

impl Quit {
    fn step(&mut self, step: Step) {
        self.step = step;
        self.stepped = Instant::now();
        self.drew = [false; SECONDS];
    }

    /// Whether it may be asking in its own window: it drew something there,
    /// and then no more. What draws all the time (a film, a turning wheel)
    /// does so whether it asks or not.
    fn asks_inside(&self) -> bool {
        let drew = self.drew.iter().filter(|drew| **drew).count();
        drew > 0 && drew < SECONDS - 1
    }
}

impl State {
    /// Command+Q pressed in window `at`; whether its app is to have Ctrl+Q.
    pub(crate) fn quit(&mut self, at: usize) -> bool {
        let app = self.windows[at].app.clone();
        let Some(front) = self.windows[at].pid else {
            self.windows[at].toplevel.close();
            return false;
        };
        let mut pids: Vec<i32> = Vec::new();
        for window in &self.windows {
            let same = window.pid == Some(front) || app.is_some() && window.app == app;
            pids.extend(window.pid.filter(|pid| same && !pids.contains(pid)));
        }
        let running = processes();
        let mut keyed = false;
        for pid in pids {
            let again = self.quits.iter().position(|quit| quit.pid == pid).map(|i| self.quits.remove(i));
            let of = self.of_process(pid);
            // It has asked something already.
            if of.iter().any(|&i| self.is_modal(i)) {
                self.quits.extend(again);
                continue;
            }
            let several = self.first_windows(pid).len() > 1;
            let focused = pid == front && self.windows[at].focused;
            let own = again.is_none() && several && focused && !self.windows[at].terminal;
            let shell = of.iter().find_map(|&i| match &self.windows[i].toplevel {
                Shell::Xdg(toplevel) => Some(toplevel.client()),
                Shell::X11(_) => None,
            });
            if own {
                keyed = true;
            } else {
                self.ask_to_close(pid, shell.as_ref());
            }
            self.quits.push(Quit {
                pid,
                first: self.first_of(pid, &running),
                since: Instant::now(),
                step: if own { Step::Keyed } else { Step::Asked },
                stepped: Instant::now(),
                drew: [false; SECONDS],
                had: of.iter().map(|&i| self.windows[i].key).collect(),
                asking: None,
                empty: None,
                started: Vec::new(),
                shell,
                answered: false,
            });
        }
        keyed
    }

    /// The process all of `pid`'s app is under, where it has an item in the
    /// bar: its window may be a helper's, started again when only that ends.
    fn first_of(&self, pid: i32, running: &[Process]) -> i32 {
        let items = self.status.pids();
        if let Some(of) = items.iter().find(|&&of| tree_from(of, running).contains(&pid)) {
            return *of;
        }
        // In a sandbox another process speaks for it: the sandbox, then.
        if items.iter().any(|&of| crate::ending::beside(of, pid, running)) { crate::ending::whole(pid, running) } else { pid }
    }

    fn of_process(&self, pid: i32) -> Vec<usize> {
        (0..self.windows.len()).filter(|&i| self.windows[i].pid == Some(pid)).collect()
    }

    /// The windows of process `pid` that are over none of its own.
    fn first_windows(&self, pid: i32) -> Vec<usize> {
        let of = self.of_process(pid);
        let over = |i: usize| self.parent_of(&self.windows[i].toplevel, Some(pid)).is_some_and(|(parent, _)| of.contains(&parent));
        of.iter().copied().filter(|&i| !over(i)).collect()
    }

    fn is_modal(&self, at: usize) -> bool {
        self.parent_of(&self.windows[at].toplevel, self.windows[at].pid).is_some_and(|(_, modal)| modal)
    }

    fn close_first(&mut self, pid: i32) {
        for i in self.first_windows(pid) {
            self.windows[i].toplevel.close();
        }
    }

    /// The windows of process `pid` asked to close, and then the app, `shell`,
    /// whether it is well: that answered, it has read the other.
    fn ask_to_close(&mut self, pid: i32, shell: Option<&ShellClient>) {
        self.close_first(pid);
        if let Some(shell) = shell {
            let _ = shell.send_ping(SERIAL_COUNTER.next_serial());
        }
    }

    /// A window of process `pid` closed by itself, not by Command+Q: that is
    /// all it is.
    pub(crate) fn not_quit(&mut self, pid: i32) {
        self.quits.retain(|quit| quit.pid != pid || matches!(quit.step, Step::Told(..) | Step::Pinged(..)));
    }

    /// Process `pid` drew `share` of a window of its anew.
    pub(crate) fn quit_drew(&mut self, pid: Option<i32>, share: f64) {
        for quit in self.quits.iter_mut().filter(|quit| Some(quit.pid) == pid && share > QUESTION) {
            let second = quit.stepped.elapsed().as_secs() as usize;
            if let Some(drew) = quit.drew.get_mut(second) {
                *drew = true;
            }
        }
    }

    pub(crate) fn quit_ponged(&mut self, client: &ShellClient) {
        for quit in self.quits.iter_mut().filter(|quit| quit.shell.as_ref() == Some(client)) {
            // Its time to ask something starts as it reads that it is to close.
            if matches!(quit.step, Step::Asked) && !quit.answered {
                let drew = quit.drew.contains(&true);
                quit.step(Step::Asked);
                quit.drew[0] = drew;
            }
            quit.answered = true;
        }
    }

    pub(crate) fn quit_answered(&mut self, pid: i32) {
        let running = processes();
        for quit in &mut self.quits {
            quit.answered |= tree_from(pid, &running).contains(&quit.pid);
        }
    }

    /// The processes that quit, which nothing else is to end.
    pub(crate) fn quit_pids(&self) -> Vec<i32> {
        self.quits.iter().map(|quit| quit.pid).collect()
    }

    /// A few times a second while an app quits.
    pub(crate) fn quits_due(&mut self) {
        if self.quits.is_empty() {
            return;
        }
        let running = processes();
        for mut quit in std::mem::take(&mut self.quits) {
            let there = running.iter().any(|each| each.pid == quit.first);
            if there && self.goes_on(&mut quit, &running) {
                self.quits.push(quit);
            } else if !there {
                // What it had started and left behind.
                for pid in quit.started.into_iter().filter(|pid| alive(*pid)) {
                    // SAFETY: a plain system call.
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                }
            }
        }
    }

    /// Whether `quit` is to be looked at again.
    fn goes_on(&mut self, quit: &mut Quit, running: &[Process]) -> bool {
        let now = Instant::now();
        let open: Vec<u64> = self.of_process(quit.pid).iter().map(|&i| self.windows[i].key).collect();
        if !open.is_empty() {
            quit.empty = None;
            let another = open.iter().any(|key| !quit.had.contains(key));
            if matches!(quit.step, Step::Told(..) | Step::Pinged(..)) {
                // It asks something before it ends.
                if another || quit.asks_inside() {
                    return false;
                }
                return self.was_told(quit, now, running);
            }
            if another {
                quit.asking = Some(now);
            } else if quit.asking.is_some_and(|last| now - last > ANSWERED) {
                return false;
            }
            let age = now - quit.stepped;
            let asks = quit.asking.is_some() || self.of_process(quit.pid).iter().any(|&i| self.is_modal(i));
            match quit.step {
                // It is closing them, or asks: in its window, it may be.
                _ if asks => {}
                Step::Keyed if open.len() == quit.had.len() => {
                    let drew = quit.drew.contains(&true);
                    if !drew && age > KEYED || age > IGNORED && !quit.asks_inside() {
                        quit.step(Step::Asked);
                        self.ask_to_close(quit.pid, quit.shell.as_ref());
                    }
                }
                // Busy, and may have something to ask once it is not.
                Step::Asked if quit.shell.is_some() && !quit.answered => {}
                Step::Asked if age > IGNORED && !quit.asks_inside() => {
                    eprintln!("saule-wayland: process {} was quit, keeps its windows and asks nothing: told to end", quit.first);
                    self.tell_to_end(quit, running);
                }
                _ => {}
            }
            return now - quit.since < FORGOTTEN;
        }
        let since = *quit.empty.get_or_insert(now);
        let tree = tree_from(quit.first, running);
        // A game goes on without the launcher it was started from, which is
        // ended after it (`ending`).
        if self.windows.iter().any(|window| window.pid.is_some_and(|pid| tree.contains(&pid))) {
            return false;
        }
        if matches!(quit.step, Step::Told(..) | Step::Pinged(..)) {
            return self.was_told(quit, now, running);
        }
        let has = self.status.pids().iter().any(|&of| crate::ending::beside(of, quit.pid, running));
        if now - since >= if has { STAYS } else { ENDS } {
            eprintln!("saule-wayland: process {} was quit and goes on without a window: told to end", quit.first);
            self.tell_to_end(quit, running);
        }
        true
    }

    /// The processes `quit`'s app started, but for another app opened from it
    /// (a browser, a game) and what that started.
    fn started_by(&self, quit: &Quit, running: &[Process]) -> Vec<i32> {
        let mut tree = tree_from(quit.first, running).split_off(1);
        for other in self.windows.iter().filter_map(|window| window.pid).filter(|pid| *pid != quit.pid && *pid != quit.first) {
            if tree.contains(&other) {
                let its = tree_from(other, running);
                tree.retain(|pid| !its.contains(pid));
            }
        }
        tree
    }

    fn tell_to_end(&self, quit: &mut Quit, running: &[Process]) {
        quit.started = self.started_by(quit, running);
        // A sandbox passes nothing on to what is in it.
        let round = running.iter().any(|each| each.pid == quit.first && each.round);
        let told = if round { quit.started.clone() } else { vec![quit.first] };
        for pid in told {
            // SAFETY: a plain system call.
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
        quit.answered = false;
        quit.step(Step::Told(Instant::now()));
    }

    /// `quit` was told to end and has not: whether it is to be looked at
    /// again.
    fn was_told(&mut self, quit: &mut Quit, now: Instant, running: &[Process]) -> bool {
        let first = quit.first;
        match quit.step {
            Step::Told(when) if now - when >= TOLD => {
                if let Some(shell) = &quit.shell {
                    let _ = shell.send_ping(SERIAL_COUNTER.next_serial());
                }
                self.status.ping(first);
                quit.step = Step::Pinged(now);
            }
            Step::Pinged(when) if now - when >= ANSWERS || quit.answered => {
                // An X11 app with a window cannot be asked: it is not known
                // to be stuck.
                let unknown = quit.shell.is_none() && self.windows.iter().any(|window| window.pid == Some(quit.pid));
                if quit.answered || unknown {
                    eprintln!("saule-wayland: process {first} was told to end and goes on: left");
                    self.ending.leave(quit.pid);
                    return false;
                }
                eprintln!("saule-wayland: process {first} was told to end and answers nothing: stopped");
                for each in self.started_by(quit, running).into_iter().chain([first]) {
                    // SAFETY: a plain system call.
                    unsafe { libc::kill(each, libc::SIGKILL) };
                }
                return false;
            }
            _ => {}
        }
        true
    }
}

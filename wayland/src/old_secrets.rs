//! Passwords from before each was kept for one app alone, whose app cannot
//! be told for certain: the app that looks for one is asked about.
//!
//! As the Secret Service has it for what is locked. A search is answered at
//! once, with the old ones it fits as locked items, of which no more is said
//! than the app gave; and the window manager's question comes up. An app that
//! can wait for a password (libsecret's, Chromium, Electron) has them
//! unlocked, and is given a prompt, which completes with the answer. Any
//! other takes what it was given open, or nothing, and goes on: allowed, it
//! finds the password the next time it looks.
//!
//! One search is one question, however many it fits. Allowed, they are that
//! app's alone; refused, that is kept beside each ([`Item::refused`]), the
//! app is asked about them no more, and another still may be. Refused once,
//! an app is asked about no other until the system starts again. A question
//! put away unanswered is as if the app had not looked.
//!
//! Settings lists the apps that were refused, and lets one ask again: the
//! window manager then has no refusal of it ([`KEPT`]). So where a refused app
//! looks, that is asked first, without a question on the screen: with the
//! refusal there still, it is as if nothing was found; without, what was kept
//! of it here is over, and the app is asked about.

use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::time::Duration;

use crate::body::{strings, variant, Body};
use crate::media::Bus;

use super::{Item, Keyring, LATER, ROOT, UNKNOWN_OWNER};

const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// As many prompts as are held at once: the oldest is then over.
const MOST: usize = 64;
/// How often the window manager is asked how its question stands. However
/// long it says nothing, its question is waited for: given up, it would stay
/// on the screen and its buttons do nothing.
const ASKS: Duration = Duration::from_millis(300);
/// What the window manager is asked with: to ask, and whether an app is
/// refused still ("no") or may ask again ("ask").
const ASK: &str = "passwords";
const KEPT: &str = "passwords kept";

/// What one search of `who`'s found of the old ones.
pub struct Question {
    pub who: String,
    /// What the app looked for, all it is told of them.
    pub wanted: Vec<(String, String)>,
    pub items: Vec<u64>,
    /// The app was refused before: whether it still is comes first.
    refused: bool,
    /// Whether the window manager is being asked.
    up: bool,
}

/// An app's way to wait for the answer.
struct Prompt {
    number: u64,
    who: String,
    items: Vec<u64>,
    /// The name on the bus of who waits, once it does.
    waits: Option<String>,
}

#[derive(Default)]
pub struct Old {
    pub questions: Vec<Question>,
    prompts: Vec<Prompt>,
    count: u64,
    /// Apps that were refused since the bridge started.
    refused: Vec<String>,
    /// What is to be said on the bus.
    said: Vec<(String, String, Body)>,
}

impl Item {
    /// Whether nobody knows whose it is.
    pub fn old(&self) -> bool {
        self.owner == UNKNOWN_OWNER || self.owner == LATER
    }
}

/// Whether the window manager has a name to ask about `who` with.
fn is_app(who: &str) -> bool {
    ["linux.", "home.", "saule."].iter().any(|kind| who.starts_with(kind))
}

impl Keyring {
    /// The old ones with all of `wanted`, which `who` is being asked about
    /// from here on. An app that says nothing of what it looks for is told of
    /// none.
    pub fn old_ones(&mut self, who: &str, wanted: &[(String, String)]) -> Vec<String> {
        if wanted.is_empty() || !is_app(who) {
            return Vec::new();
        }
        let fits = |item: &&Item| item.old() && item.fits(wanted);
        let found: Vec<(u64, String)> = self.items().iter().filter(fits).map(|item| (item.number, item.path())).collect();
        let asked = |number: &u64| self.old.questions.iter().any(|one| one.who == who && one.items.contains(number));
        let items: Vec<u64> = found.iter().map(|(number, _)| *number).filter(|number| !asked(number)).collect();
        // Those it was refused before, and those it was not.
        let all = self.old.refused.iter().any(|app| app == who);
        let here = |item: &&Item| all || item.refused.iter().any(|app| app == who);
        let before: Vec<u64> = self.items().iter().filter(here).map(|item| item.number).collect();
        let (before, others): (Vec<u64>, Vec<u64>) = items.into_iter().partition(|number| before.contains(number));
        for (items, refused) in [(before, true), (others, false)] {
            if !items.is_empty() {
                self.old.questions.push(Question { who: who.to_string(), wanted: wanted.to_vec(), items, refused, up: false });
            }
        }
        found.into_iter().map(|(_, path)| path).collect()
    }

    /// What `who` looked for as it found old item `number`, if that is being
    /// asked about.
    pub fn asked_about(&self, who: &str, number: u64) -> Option<&[(String, String)]> {
        self.old.questions.iter().find(|one| one.who == who && one.items.contains(&number)).map(|one| &one.wanted[..])
    }

    /// A prompt for `items`, which `who` may wait at: its path.
    pub fn prompt(&mut self, who: &str, items: Vec<u64>) -> String {
        if self.old.prompts.len() >= MOST {
            let first = self.old.prompts.remove(0);
            self.complete(first);
        }
        self.old.count += 1;
        let number = self.old.count;
        self.old.prompts.push(Prompt { number, who: who.to_string(), items, waits: None });
        format!("{ROOT}/prompt/{number}")
    }

    pub fn has_prompt(&self, who: &str, number: u64) -> bool {
        self.old.prompts.iter().any(|one| one.number == number && one.who == who)
    }

    /// `name`, on the bus, waits at prompt `number`, or (`dismissed`) no
    /// longer wants it.
    pub fn wait_at(&mut self, number: u64, name: &str, dismissed: bool) {
        if let Some(one) = self.old.prompts.iter_mut().find(|one| one.number == number) {
            one.waits = Some(name.to_string());
            if dismissed {
                one.items.clear();
            }
        }
        self.settle();
    }

    /// Complete the prompts whose question is over.
    fn settle(&mut self) {
        let prompts = std::mem::take(&mut self.old.prompts);
        for one in prompts {
            let open = one.items.iter().any(|number| self.asked_about(&one.who, *number).is_some());
            if open || one.waits.is_none() {
                self.old.prompts.push(one);
            } else {
                self.complete(one);
            }
        }
    }

    fn complete(&mut self, prompt: Prompt) {
        let Some(name) = prompt.waits else {
            return;
        };
        let its = |item: &&Item| item.owner == prompt.who && prompt.items.contains(&item.number);
        let paths: Vec<String> = self.items().iter().filter(its).map(Item::path).collect();
        let body = Body::default()
            .with("b", |out| crate::body::number(out, paths.is_empty().into()))
            .with("v", |out| variant(out, "ao", |out| strings(out, paths.iter().map(String::as_str))));
        self.old.said.push((name, format!("{ROOT}/prompt/{}", prompt.number), body));
    }

    /// The window manager's answer about `who`: "yes", "no", or anything else
    /// for none; of one refused before, "ask" where it may ask again.
    pub fn answered(&mut self, who: &str, word: &str) {
        let Some(at) = self.old.questions.iter().position(|one| one.who == who && one.up) else {
            return;
        };
        if self.old.questions[at].refused {
            if word == "ask" {
                self.ask_again(who);
            } else {
                self.old.questions.retain(|one| one.who != who || !one.refused);
            }
            return self.settle();
        }
        let question = self.old.questions.remove(at);
        for item in self.items().iter_mut().filter(|item| item.old() && question.items.contains(&item.number)) {
            match word {
                "yes" => {
                    item.owner = who.to_string();
                    item.refused.clear();
                }
                "no" if !item.refused.iter().any(|app| app == who) => item.refused.push(who.to_string()),
                _ => {}
            }
        }
        if word == "no" {
            self.old.refused.push(who.to_string());
        }
        if word != "yes" {
            // What else it looked for meanwhile: not one question after
            // another, for who has just answered.
            self.old.questions.retain(|one| one.who != who);
        }
        if word == "yes" || word == "no" {
            // Not kept, it holds until the system starts again.
            let _ = self.keep();
        }
        self.settle();
    }

    /// `who` was refused, and may ask again: what it looked for is asked now.
    fn ask_again(&mut self, who: &str) {
        self.old.refused.retain(|app| app != who);
        for item in self.items() {
            item.refused.retain(|app| app != who);
        }
        // One search is one question, whatever of it was refused before.
        let mut kept: Vec<Question> = Vec::new();
        for mut one in std::mem::take(&mut self.old.questions) {
            if one.who == who {
                (one.refused, one.up) = (false, false);
                if let Some(same) = kept.iter_mut().find(|same| same.who == who && same.wanted == one.wanted) {
                    same.items.append(&mut one.items);
                    continue;
                }
            }
            kept.push(one);
        }
        self.old.questions = kept;
        // Not kept, it is found out once more the next time.
        let _ = self.keep();
    }

    /// The apps to ask about now, one question of each at a time; and whether
    /// each was refused before.
    fn to_ask(&mut self) -> Vec<(String, bool)> {
        let mut now = Vec::new();
        for at in 0..self.old.questions.len() {
            let who = self.old.questions[at].who.clone();
            if !self.old.questions.iter().any(|one| one.up && one.who == who) {
                self.old.questions[at].up = true;
                now.push((who, self.old.questions[at].refused));
            }
        }
        now
    }

    #[cfg(test)]
    pub fn to_ask_for_test(&mut self) -> Vec<String> {
        self.to_ask().into_iter().map(|(who, _)| who).collect()
    }

    /// Have the window manager ask, which says the answer to `line`; and say
    /// on the bus what is to be said.
    pub fn go_on(&mut self, bus: &mut Bus, line: &UnixDatagram) -> Result<(), String> {
        for (who, refused) in self.to_ask() {
            if !ask(&who, refused, line) {
                self.answered(&who, "");
            }
        }
        for (name, path, body) in std::mem::take(&mut self.old.said) {
            bus.signal(Some(&name), &path, PROMPT, "Completed", &body)?;
        }
        Ok(())
    }
}

/// Wait for the bus, or for an answer on `line`: that one, if it came.
pub fn next(bus: &Bus, line: &UnixDatagram) -> Option<(String, String)> {
    if bus.has_kept() {
        return None;
    }
    let wait = |fd: i32| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let mut ready = [wait(line.as_raw_fd()), wait(bus.as_raw_fd())];
    loop {
        // SAFETY: two pollfds of descriptors that are open here.
        unsafe { libc::poll(ready.as_mut_ptr(), 2, -1) };
        if ready[0].revents != 0 {
            let mut said = [0u8; 256];
            let read = line.recv(&mut said).unwrap_or(0);
            let said = String::from_utf8_lossy(&said[..read]).into_owned();
            return said.split_once('\t').map(|(who, word)| (who.to_string(), word.to_string()));
        }
        if ready[1].revents != 0 {
            return None;
        }
    }
}

/// Ask about `who` in a thread of its own: no other app's passwords wait for
/// the answer. One `refused` before is not asked about: only whether it is
/// still refused.
fn ask(who: &str, refused: bool, line: &UnixDatagram) -> bool {
    let Ok(line) = line.try_clone() else {
        return false;
    };
    let who = who.to_string();
    let asked = std::thread::Builder::new().name("password asks".into()).stack_size(128 << 10).spawn(move || {
        let mut looper = saule_ipc::Looper::new();
        let (what, mut first) = if refused { (KEPT, false) } else { (ASK, true) };
        let word = loop {
            let word = crate::sound_gate::may_use(&mut looper, &who, what, first);
            if word != "asked" {
                break word;
            }
            first = false;
            std::thread::sleep(ASKS);
        };
        let _ = line.send(format!("{who}\t{word}").as_bytes());
    });
    asked.is_ok()
}

/// Two ends of a line for the answers: where they are said, and heard.
pub fn line() -> std::io::Result<(UnixDatagram, UnixDatagram)> {
    UnixDatagram::pair()
}

#[cfg(test)]
#[path = "old_secrets_tests.rs"]
mod tests;

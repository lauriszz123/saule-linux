//! Apps that keep the screen on, or the computer awake, by the session bus.
//! VLC, and what is made with SDL, call `org.freedesktop.ScreenSaver` where
//! they play a film or a game, and have no other way. Chromium, and
//! Electron's apps with it, ask one of three, by which desktop they take
//! this for: GNOME's session, for a film and for a download, or that one
//! and `org.freedesktop.PowerManagement`. (Others say so of a window:
//! `asks.rs`.)
//!
//! A thread answers the bus by those names, waiting on it alone. Who asked
//! is remembered with what it was given, and forgotten once it says so or
//! leaves the bus: an app that crashed does not keep the screen on.

use std::sync::Mutex;

use crate::media::{Bus, Message, Value};

const SCREEN: &str = "org.freedesktop.ScreenSaver";
const POWER: &str = "org.freedesktop.PowerManagement";
const POWER_INHIBIT: &str = "org.freedesktop.PowerManagement.Inhibit";
const SESSION: &str = "org.gnome.SessionManager";
const BUS: &str = "org.freedesktop.DBus";

/// What of GNOME's session is kept from happening: the computer sleeping,
/// and the person being taken for gone.
const NO_SLEEP: i64 = 4;
const NO_IDLE: i64 = 8;

static WANTED: Mutex<Option<Keep>> = Mutex::new(None);

/// What is kept on: the screen, or the computer alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    System,
    Display,
}

/// An app that keeps something on, as it calls itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keep {
    pub what: What,
    pub who: String,
}

/// What an app keeps on by the bus, the most of it.
pub fn wanted() -> Option<Keep> {
    WANTED.lock().map(|wanted| wanted.clone()).unwrap_or_default()
}

fn want(now: Option<Keep>) {
    if let Ok(mut wanted) = WANTED.lock() {
        if *wanted != now {
            *wanted = now;
            crate::wake::MAIN.ring();
        }
    }
}

/// Who keeps what on, by the number each was given.
#[derive(Default)]
struct Keeping {
    last: u32,
    by: Vec<(u32, String, Keep)>,
}

/// What a call is answered with.
#[derive(Debug, PartialEq)]
enum Answer {
    Number(u32),
    Truth(bool),
    Done,
    /// Not a call known here.
    Unknown,
}

impl Keeping {
    fn called(&mut self, iface: &str, member: &str, sender: &str, body: &[Value]) -> Answer {
        let who = body.first().and_then(Value::str).filter(|who| !who.is_empty()).unwrap_or("a Linux app");
        let mut keep = |what: Option<What>| {
            self.last += 1;
            if let Some(what) = what {
                self.by.push((self.last, sender.to_string(), Keep { what, who: who.to_string() }));
            }
            Answer::Number(self.last)
        };
        match (iface, member, body) {
            (SCREEN, "Inhibit", _) => keep(Some(What::Display)),
            (POWER_INHIBIT, "Inhibit", _) => keep(Some(What::System)),
            (SESSION, "Inhibit", [_, _, _, Value::Int(flags)]) => keep(match flags {
                flags if flags & NO_IDLE != 0 => Some(What::Display),
                flags if flags & NO_SLEEP != 0 => Some(What::System),
                // Logging out, or changing to another person: not kept from.
                _ => None,
            }),
            (SCREEN | POWER_INHIBIT, "UnInhibit", [Value::Int(given)]) | (SESSION, "Uninhibit", [Value::Int(given)]) => {
                self.by.retain(|(number, by, _)| i64::from(*number) != *given || by != sender);
                Answer::Done
            }
            (SCREEN, "SimulateUserActivity" | "Lock", _) => Answer::Done,
            (SCREEN, "GetActive", _) => Answer::Truth(false),
            (POWER_INHIBIT, "HasInhibit", _) => Answer::Truth(!self.by.is_empty()),
            _ => Answer::Unknown,
        }
    }

    fn left(&mut self, name: &str) {
        self.by.retain(|(_, by, _)| by != name);
    }

    /// The most that is kept on, by who asked for it first.
    fn most(&self) -> Option<Keep> {
        let most = self.by.iter().map(|(_, _, keep)| keep.what).max()?;
        self.by.iter().find(|(_, _, keep)| keep.what == most).map(|(_, _, keep)| keep.clone())
    }
}

pub fn watch() {
    let _ = std::thread::Builder::new().name("awake".into()).spawn(|| {
        if let Err(e) = Bus::soon().and_then(serve) {
            eprintln!("saule-wayland: apps cannot keep the screen on by the session bus: {e}");
        }
        want(None);
    });
}

fn serve(mut bus: Bus) -> Result<(), String> {
    bus.own(SCREEN)?;
    for name in [POWER, POWER_INHIBIT, SESSION] {
        if let Err(e) = bus.own(name) {
            eprintln!("saule-wayland: {e}");
        }
    }
    let left = "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg2=''";
    bus.call(BUS, "/org/freedesktop/DBus", BUS, "AddMatch", &[left])?;
    let mut keeping = Keeping::default();
    loop {
        let message = bus.read()?;
        match message.kind {
            1 => {
                let answer = keeping.called(&message.iface, &message.member, &message.sender, &message.body);
                answered(&mut bus, &message, answer)?;
            }
            4 if message.member == "NameOwnerChanged" => {
                if let Some(Value::Str(name)) = message.body.first() {
                    keeping.left(name);
                }
            }
            _ => {}
        }
        want(keeping.most());
    }
}

fn answered(bus: &mut Bus, to: &Message, answer: Answer) -> Result<(), String> {
    match answer {
        Answer::Number(n) => bus.reply(to, "u", &n.to_le_bytes()),
        Answer::Truth(is) => bus.reply(to, "b", &u32::from(is).to_le_bytes()),
        Answer::Done => bus.reply(to, "", &[]),
        Answer::Unknown => bus.refuse(to, "org.freedesktop.DBus.Error.UnknownMethod"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_keeps_the_screen_on_until_it_says_or_leaves() {
        let mut keeping = Keeping::default();
        let why = [Value::Str("VLC".into()), Value::Str("Playing".into())];
        assert_eq!(keeping.called(SCREEN, "Inhibit", ":1.4", &why), Answer::Number(1));
        assert_eq!(keeping.called(SCREEN, "Inhibit", ":1.5", &why), Answer::Number(2));
        // Not another's to give back.
        keeping.called(SCREEN, "UnInhibit", ":1.5", &[Value::Int(1)]);
        assert_eq!(keeping.by.len(), 2);
        keeping.called(SCREEN, "UnInhibit", ":1.4", &[Value::Int(1)]);
        assert_eq!(keeping.by.iter().map(|(n, ..)| *n).collect::<Vec<_>>(), [2]);
        keeping.left(":1.5");
        assert_eq!(keeping.most(), None);
        assert_eq!(keeping.called(SCREEN, "Introspect", ":1.4", &[]), Answer::Unknown);
    }

    #[test]
    fn a_download_keeps_the_computer_awake_and_not_the_screen_on() {
        let mut keeping = Keeping::default();
        let says = |who: &str| [Value::Str(who.into()), Value::Str("why".into())];
        let keep = |what, who: &str| Some(Keep { what, who: who.into() });
        keeping.called(POWER_INHIBIT, "Inhibit", ":1.4", &says("Chrome"));
        assert_eq!(keeping.most(), keep(What::System, "Chrome"));
        // The app, its window, why, and what it wants.
        let gnome = |flags| [Value::Str("Slack".into()), Value::Int(0), Value::Str("why".into()), Value::Int(flags)];
        assert_eq!(keeping.called(SESSION, "Inhibit", ":1.5", &gnome(1)), Answer::Number(2));
        assert_eq!(keeping.by.len(), 1);
        keeping.called(SESSION, "Inhibit", ":1.5", &gnome(NO_SLEEP | NO_IDLE));
        assert_eq!(keeping.most(), keep(What::Display, "Slack"));
        keeping.called(SESSION, "Uninhibit", ":1.5", &[Value::Int(3)]);
        assert_eq!(keeping.most(), keep(What::System, "Chrome"));
    }
}

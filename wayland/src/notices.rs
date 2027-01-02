//! Linux apps' notifications: `org.freedesktop.Notifications` on their
//! session bus, which `notify-send`, libnotify, Chromium, Electron and
//! Flatpak's portal tell theirs to. Shown as every app's here are, by the
//! window manager (`saule.wm`): a card with the app's icon, kept in
//! Notification Centre, quiet as Settings has it.
//!
//! A thread answers the bus, waiting on it alone until the first of them;
//! from then on also on the window manager, which says what a card was
//! answered with. One that does not know Linux apps' (`noticeOf`) is told
//! the words.

use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use saule_ipc::{CallError, ConnId, Handler, Looper, Wire, ROOT};

use crate::body::Body;
use crate::media::{Bus, Message, Value};
use crate::wake::Bell;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const WM: &str = "saule.wm";
const UNKNOWN: &str = "org.freedesktop.DBus.Error.UnknownMethod";

/// Why a notification went, as the specification numbers it.
const DISMISSED: u32 = 2;
const TAKEN_BACK: u32 = 3;

/// The action that is the notification itself clicked, and no button.
const CLICKED: &str = "default";

/// What an app asks to have shown.
#[derive(Debug, PartialEq)]
struct Asked {
    /// Its number, given back to be changed; 0 for a new one.
    replaces: u32,
    /// Its desktop entry where it says it, else its name.
    app: String,
    title: String,
    body: String,
    /// What each of its buttons is called to the app, and says.
    buttons: Vec<(String, String)>,
}

impl Asked {
    fn read(body: &[Value]) -> Option<Asked> {
        let [Value::Str(name), Value::Int(replaces), _, Value::Str(title), Value::Str(said), Value::List(actions), Value::Dict(hints), ..] = body else {
            return None;
        };
        let entry = hints.iter().find(|(hint, _)| hint.str() == Some("desktop-entry")).and_then(|(_, value)| value.str());
        let words: Vec<&str> = actions.iter().filter_map(Value::str).collect();
        let buttons = words.chunks_exact(2).filter(|pair| pair[0] != CLICKED && !pair[1].trim().is_empty());
        Some(Asked {
            replaces: u32::try_from(*replaces).unwrap_or(0),
            app: entry.filter(|entry| !entry.is_empty()).unwrap_or(name).trim_end_matches(".desktop").to_string(),
            title: if title.trim().is_empty() { name.clone() } else { title.clone() },
            body: said_plainly(said),
            buttons: buttons.map(|pair| (pair[0].to_string(), pair[1].to_string())).collect(),
        })
    }

    /// Its app as the window manager is told of apps (`setApp`): the entry
    /// and its name, a tab between.
    fn app_line(&self) -> String {
        let all = crate::apps::entries();
        let same = |one: &str| one.eq_ignore_ascii_case(&self.app);
        let app = all.iter().find(|app| same(&app.id)).or_else(|| all.iter().find(|app| same(&app.name) || same(&app.class)));
        match app {
            Some(app) => format!("{}\t{}", app.id, app.name),
            None => format!("{0}\t{0}", self.app.replace(['\t', '\n'], " ")),
        }
    }
}

/// A notification's words without the marks some apps write them with
/// (`<b>`, `&amp;`), told or not that they are not drawn.
fn said_plainly(said: &str) -> String {
    let mut out = String::new();
    let mut rest = said;
    while let Some(at) = rest.find('<') {
        out.push_str(&rest[..at]);
        let tag = &rest[at + 1..];
        let named = tag.trim_start_matches('/').starts_with(|c: char| c.is_ascii_alphabetic());
        match tag.find('>').filter(|_| named) {
            Some(end) => {
                if tag[..end].starts_with("br") {
                    out.push('\n');
                }
                rest = &tag[end + 1..];
            }
            // "a < b".
            None => {
                out.push('<');
                rest = tag;
            }
        }
    }
    out.push_str(rest);
    for (mark, sign) in [("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&apos;", "'"), ("&#39;", "'"), ("&amp;", "&")] {
        out = out.replace(mark, sign);
    }
    out
}

/// One being shown: its number here, the window manager's, its app on the
/// bus, and its buttons.
struct Shown {
    number: u32,
    card: i64,
    by: String,
    buttons: Vec<(String, String)>,
    /// Its app's desktop entry.
    entry: String,
}

/// What the window manager said cards were answered with: to the main loop,
/// as it has one ear for each process (`saule.rs`, `follow`).
static ANSWERS: Mutex<Vec<(i64, String)>> = Mutex::new(Vec::new());
static BELL: Bell = Bell::new();
static WANTED: AtomicBool = AtomicBool::new(false);

/// Whether a card was shown, whose answer is to be listened for.
pub fn wanted() -> bool {
    WANTED.load(Ordering::Relaxed)
}

pub fn answered(card: i64, action: &str) {
    if let Ok(mut answers) = ANSWERS.lock() {
        answers.push((card, action.to_string()));
    }
    BELL.ring();
}

/// Nothing is said on the thread's own connection.
struct Nothing;

impl Handler for Nothing {
    fn call(&mut self, _: &mut Looper, _: ConnId, _: u64, _: &str, _: Vec<Wire>) -> Result<Vec<Wire>, String> {
        Ok(Vec::new())
    }
}

/// What an app is told of a card's answer: which of its actions, if one.
fn chosen(buttons: &[(String, String)], action: &str) -> Option<String> {
    match action {
        "" => Some(CLICKED.to_string()),
        "dismissed" => None,
        // The window manager shows a button's words cut to fit.
        word => buttons.iter().find(|(_, words)| words.trim().starts_with(word)).map(|(key, _)| key.clone()),
    }
}

struct Notices {
    looper: Looper,
    /// The window manager, once there was something to show.
    wm: Option<ConnId>,
    shown: Vec<Shown>,
    last: u32,
}

/// So many are remembered as shown, those before let go of: a card kept in
/// Notification Centre by Do Not Disturb is never answered.
const MOST: usize = 64;

impl Notices {
    fn wm(&mut self) -> Option<ConnId> {
        if let Some(wm) = self.wm.filter(|wm| self.looper.is_open(*wm)) {
            return Some(wm);
        }
        let wm = self.looper.connect(WM).ok()?;
        WANTED.store(true, Ordering::Relaxed);
        crate::wake::MAIN.ring();
        self.wm = Some(wm);
        Some(wm)
    }

    /// Show what is `asked` by the app `by`: the number it is known by.
    fn show(&mut self, asked: &Asked, by: &str) -> u32 {
        let before = self.shown.iter().position(|shown| shown.number == asked.replaces && shown.by == by).map(|at| self.shown.remove(at));
        let number = match &before {
            Some(shown) => shown.number,
            None => {
                self.last += 1;
                self.last
            }
        };
        let Some(wm) = self.wm() else {
            return number;
        };
        let text = |text: &str| Wire::Str(text.to_string());
        let words = asked.buttons.iter().map(|(_, words)| text(words)).collect();
        let card = before.map_or(0, |shown| shown.card);
        let app = asked.app_line();
        let entry = app.split('\t').next().unwrap_or("").to_string();
        let said = vec![text(&app), text(&asked.title), text(&asked.body), Wire::List(words), Wire::Int(card)];
        match self.looper.call(&mut Nothing, wm, ROOT, "noticeOf", said) {
            Ok(reply) => {
                if let Some(Wire::Int(card)) = reply.first() {
                    self.shown.push(Shown { number, card: *card, by: by.to_string(), buttons: asked.buttons.clone(), entry });
                    if self.shown.len() > MOST {
                        self.shown.remove(0);
                    }
                }
            }
            Err(CallError::Remote(_)) => {
                let _ = self.looper.call(&mut Nothing, wm, ROOT, "notify", vec![text(&asked.title), text(&asked.body)]);
            }
            Err(_) => {}
        }
        number
    }

    fn called(&mut self, bus: &mut Bus, message: &Message) -> Result<(), String> {
        let reply = |bus: &mut Bus, body: Body| bus.reply(message, &body.signature, &body.bytes);
        match (message.member.as_str(), message.body.as_slice()) {
            ("Notify", body) => match Asked::read(body) {
                Some(mut asked) => {
                    // Whose it is, where that is known, and not whose it says.
                    asked.app = bus.process_of(&message.sender).and_then(|app| crate::apart::of(&app)).unwrap_or(asked.app);
                    let number = self.show(&asked, &message.sender);
                    reply(bus, Body::default().number(number))
                }
                None => bus.refuse(message, "org.freedesktop.DBus.Error.InvalidArgs"),
            },
            ("CloseNotification", [Value::Int(number)]) => {
                let its = |shown: &Shown| i64::from(shown.number) == *number && shown.by == message.sender;
                if let Some(at) = self.shown.iter().position(its) {
                    let shown = self.shown.remove(at);
                    if let Some(wm) = self.wm() {
                        let _ = self.looper.call(&mut Nothing, wm, ROOT, "closeNotice", vec![Wire::Int(shown.card)]);
                    }
                    closed(bus, &shown, TAKEN_BACK)?;
                }
                reply(bus, Body::default())
            }
            ("GetCapabilities", _) => reply(bus, Body::default().strings(["actions", "body", "persistence"])),
            ("GetServerInformation", _) => {
                let version = env!("CARGO_PKG_VERSION");
                reply(bus, Body::default().string("Saule Linux").string("Saule").string(version).string("1.2"))
            }
            _ => bus.refuse(message, UNKNOWN),
        }
    }

    /// Tell the apps what their cards were answered with.
    fn tell(&mut self, bus: &mut Bus) -> Result<(), String> {
        for (card, action) in ANSWERS.lock().map(|mut answers| std::mem::take(&mut *answers)).unwrap_or_default() {
            let Some(at) = self.shown.iter().position(|shown| shown.card == card) else {
                continue;
            };
            let shown = self.shown.remove(at);
            if let Some(key) = chosen(&shown.buttons, &action) {
                bus.signal(Some(&shown.by), PATH, NAME, "ActionInvoked", &Body::default().number(shown.number).string(&key))?;
            }
            if action.is_empty() {
                // The app has no window's leave to come forward by itself.
                crate::saule::raise_in_running(&shown.entry);
            }
            closed(bus, &shown, DISMISSED)?;
        }
        Ok(())
    }
}

fn closed(bus: &mut Bus, shown: &Shown, why: u32) -> Result<(), String> {
    bus.signal(Some(&shown.by), PATH, NAME, "NotificationClosed", &Body::default().number(shown.number).number(why))
}

pub fn watch() {
    let _ = std::thread::Builder::new().name("notices".into()).stack_size(256 << 10).spawn(|| {
        if let Err(e) = Bus::soon().and_then(serve) {
            eprintln!("saule-wayland: apps' notifications are not shown: {e}");
        }
    });
}

fn serve(mut bus: Bus) -> Result<(), String> {
    bus.own(NAME)?;
    let mut notices = Notices { looper: Looper::new(), wm: None, shown: Vec::new(), last: 0 };
    loop {
        let mut fds = vec![bus.as_raw_fd(), BELL.fd()];
        fds.extend(notices.looper.raw_fds());
        if !bus.has_kept() {
            wait(&mut fds);
        } else {
            fds.clear();
        }
        if bus.has_kept() || fds.contains(&bus.as_raw_fd()) {
            let message = bus.read()?;
            if message.kind == 1 {
                notices.called(&mut bus, &message)?;
            }
        }
        BELL.heard();
        while matches!(notices.looper.dispatch(&mut Nothing, Some(std::time::Duration::ZERO)), Ok(n) if n > 0) {}
        notices.tell(&mut bus)?;
    }
}

/// Wait until something is to be read from one of `fds`: those it is.
pub(crate) fn wait(fds: &mut Vec<i32>) {
    let mut asked: Vec<libc::pollfd> = fds.iter().map(|fd| libc::pollfd { fd: *fd, events: libc::POLLIN, revents: 0 }).collect();
    // SAFETY: as many as are there, for the length of the call.
    unsafe { libc::poll(asked.as_mut_ptr(), asked.len() as libc::nfds_t, -1) };
    *fds = asked.iter().filter(|fd| fd.revents != 0).map(|fd| fd.fd).collect();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Str(s.into())
    }

    #[test]
    fn what_an_app_asks_to_show_is_read() {
        let actions = ["default", "Open", "reply", "Reply", "mute", " "].map(text).to_vec();
        let hints = Value::Dict(vec![(text("urgency"), Value::Int(1)), (text("desktop-entry"), text("slack"))]);
        let body = [text("Slack Desktop"), Value::Int(0), text(""), text("Ada"), text("<b>Hello</b> &amp; 1 < 2<br/>bye"), Value::List(actions), hints, Value::Int(-1)];
        let asked = Asked::read(&body).unwrap();
        assert_eq!(
            asked,
            Asked { replaces: 0, app: "slack".into(), title: "Ada".into(), body: "Hello & 1 < 2\nbye".into(), buttons: vec![("reply".into(), "Reply".into())] }
        );
        assert_eq!(Asked::read(&body[..5]), None);
    }

    #[test]
    fn a_card_s_answer_is_the_app_s_action() {
        let buttons = [("reply".to_string(), "Reply to all of them".to_string())];
        assert_eq!(chosen(&buttons, ""), Some("default".into()));
        assert_eq!(chosen(&buttons, "Reply to all of the"), Some("reply".into()));
        assert_eq!(chosen(&buttons, "dismissed"), None);
    }
}

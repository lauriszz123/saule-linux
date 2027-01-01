//! The items Linux apps put in the bar (a chat's, a sync service's), as
//! they say them on their session bus: `org.kde.StatusNotifierItem`, which
//! KDE's, Electron's, Qt's and Ayatana's (GTK) all are, and their menus,
//! `com.canonical.dbusmenu`. The bar's side is `status.rs`.
//!
//! A thread is what they register with (`org.kde.StatusNotifierWatcher`):
//! an app that finds none shows no item, or hides its window where nobody
//! can bring it back. It waits on the bus and on what the bridge sends it
//! (`Order`), and wakes for nothing else. No app is waited for: each answer
//! is taken as it comes, and one that hangs has an item that does nothing.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::body::{variant, Body};
use crate::media::{put_str, Bus, Message, Value};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

const ABOUT: &str = "<node><interface name=\"org.kde.StatusNotifierWatcher\">\
<method name=\"RegisterStatusNotifierItem\"><arg type=\"s\" direction=\"in\"/></method>\
<method name=\"RegisterStatusNotifierHost\"><arg type=\"s\" direction=\"in\"/></method>\
<property name=\"RegisteredStatusNotifierItems\" type=\"as\" access=\"read\"/>\
<property name=\"IsStatusNotifierHostRegistered\" type=\"b\" access=\"read\"/>\
<property name=\"ProtocolVersion\" type=\"i\" access=\"read\"/>\
<signal name=\"StatusNotifierItemRegistered\"><arg type=\"s\"/></signal>\
<signal name=\"StatusNotifierItemUnregistered\"><arg type=\"s\"/></signal>\
<signal name=\"StatusNotifierHostRegistered\"/></interface></node>";

/// Whose an item is: its app's name on the bus and its path there.
pub type At = (String, String);

/// An item's picture as its app has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Icon {
    #[default]
    None,
    /// By its name in an icon theme, and the app's own folder of them.
    Named(String, Option<PathBuf>),
    /// Its pixels: wide, high, and four bytes each, alpha first.
    Drawn(usize, usize, Vec<u8>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub icon: Icon,
    /// The process it is of, 0 until the bus said.
    pub pid: i32,
    menu: Option<String>,
    shown: bool,
}

/// A line of an item's menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    Rule,
    Choice { id: i64, title: String, enabled: bool, checked: bool },
}

pub enum News {
    /// An item come or changed.
    Item(At, Item),
    Gone(At),
    /// The menu asked for.
    Menu(At, Vec<Line>),
    /// The app of an item answers, whatever it says.
    Answers(At),
}

pub enum Order {
    /// Clicked: its menu, or what the click is for where it has none.
    Press(At),
    /// Clicked with the middle button.
    Middle(At),
    /// Turned over it, by so many steps: across, and down.
    Wheel(At, i32, i32),
    /// An item of its menu chosen; None where it was closed without.
    Chosen(At, Option<i64>),
    /// Asked whether its app answers.
    Ping(At),
}

/// The thread's other end.
pub struct Tray {
    orders: Sender<Order>,
    news: Receiver<News>,
    /// A byte each way for something sent: what the other waits on.
    wake: UnixStream,
}

impl Tray {
    pub fn start() -> Option<Tray> {
        let (orders, taken) = channel();
        let (send, news) = channel();
        let (wake, theirs) = UnixStream::pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        theirs.set_nonblocking(true).ok()?;
        let thread = std::thread::Builder::new().name("tray".into()).stack_size(256 << 10);
        let started = thread.spawn(move || {
            let served = Bus::soon().and_then(|bus| Watcher::new(bus, send, theirs).serve(&taken));
            if let Err(e) = served {
                eprintln!("saule-wayland: apps have no items in the bar: {e}");
            }
        });
        started.ok().map(|_| Tray { orders, news, wake })
    }

    pub fn fd(&self) -> i32 {
        self.wake.as_raw_fd()
    }

    pub fn order(&self, order: Order) {
        if self.orders.send(order).is_ok() {
            let _ = (&self.wake).write(&[1]);
        }
    }

    pub fn news(&self) -> Vec<News> {
        drain(&self.wake);
        self.news.try_iter().collect()
    }
}

fn drain(wake: &UnixStream) {
    let mut bytes = [0; 64];
    while matches!((&mut &*wake).read(&mut bytes), Ok(n) if n > 0) {}
}

/// What was asked of an app, by the number of the call.
enum Asked {
    Properties,
    Pid,
    /// Its menu, asked for again once where parts of it came empty.
    Layout(bool),
    /// What the click is for: where it knows no such thing, its own menu.
    Activate,
    Ping,
}

#[derive(Default)]
struct Known {
    item: Item,
    /// Its properties are asked for, and changed since.
    asking: bool,
    again: bool,
    /// Its properties have come once.
    here: bool,
}

struct Watcher {
    bus: Bus,
    news: Sender<News>,
    wake: UnixStream,
    items: Vec<(At, Known)>,
    asked: HashMap<u32, (At, Asked)>,
}

impl Watcher {
    fn new(bus: Bus, news: Sender<News>, wake: UnixStream) -> Watcher {
        Watcher { bus, news, wake, items: Vec::new(), asked: HashMap::new() }
    }

    fn serve(mut self, orders: &Receiver<Order>) -> Result<(), String> {
        for rule in [
            format!("type='signal',sender='{BUS}',member='NameOwnerChanged',arg2=''"),
            format!("type='signal',interface='{ITEM}'"),
            format!("type='signal',interface='{PROPERTIES}',arg0='{ITEM}'"),
        ] {
            self.bus.call(BUS, BUS_PATH, BUS, "AddMatch", &[&rule])?;
        }
        self.bus.own(WATCHER)?;
        self.bus.signal(None, WATCHER_PATH, WATCHER, "StatusNotifierHostRegistered", &Body::default())?;
        loop {
            if !self.bus.has_kept() {
                let on = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
                let mut fds = [on(self.bus.as_raw_fd()), on(self.wake.as_raw_fd())];
                // SAFETY: two pollfds over descriptors held open.
                unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
                if fds[1].revents != 0 {
                    if fds[1].revents & libc::POLLHUP != 0 {
                        return Ok(());
                    }
                    drain(&self.wake);
                    for order in orders.try_iter() {
                        self.ordered(order)?;
                    }
                }
                if fds[0].revents == 0 {
                    continue;
                }
            }
            let message = self.bus.read()?;
            match message.kind {
                1 => self.called(&message)?,
                4 => self.heard(&message)?,
                _ => self.answered(message)?,
            }
        }
    }

    fn tell(&self, news: News) {
        if self.news.send(news).is_ok() {
            let _ = (&self.wake).write(&[1]);
        }
    }

    fn known(&mut self, at: &At) -> Option<&mut Known> {
        self.items.iter_mut().find(|(known, _)| known == at).map(|(_, known)| known)
    }

    fn ask(&mut self, at: &At, asked: Asked, iface: &str, member: &str, with: Body) -> Result<(), String> {
        let path = match iface {
            MENU => self.known(at).and_then(|k| k.item.menu.clone()).unwrap_or_default(),
            _ => at.1.clone(),
        };
        let number = self.bus.ask(&at.0, &path, iface, member, &with)?;
        self.asked.insert(number, (at.clone(), asked));
        Ok(())
    }

    // ---- What apps say ---------------------------------------------------

    fn called(&mut self, message: &Message) -> Result<(), String> {
        let yes = |out: &mut Vec<u8>| variant(out, "b", |out| crate::body::number(out, 1));
        let version = |out: &mut Vec<u8>| variant(out, "i", |out| crate::body::number(out, 0));
        let names: Vec<String> = self.items.iter().map(|((bus, path), _)| format!("{bus}{path}")).collect();
        let list = |out: &mut Vec<u8>| variant(out, "as", |out| crate::body::strings(out, names.iter().map(String::as_str)));
        let body = match (message.member.as_str(), message.body.as_slice()) {
            ("RegisterStatusNotifierItem", [Value::Str(what)]) => {
                self.bus.reply(message, "", &[])?;
                return self.registered(&message.sender, what);
            }
            ("RegisterStatusNotifierHost" | "Ping", _) => Body::default(),
            ("Get", [_, Value::Str(name)]) => match name.as_str() {
                "IsStatusNotifierHostRegistered" => Body::default().with("v", yes),
                "ProtocolVersion" => Body::default().with("v", version),
                "RegisteredStatusNotifierItems" => Body::default().with("v", list),
                _ => return self.bus.refuse(message, "org.freedesktop.DBus.Error.UnknownProperty"),
            },
            ("GetAll", _) => Body::default().with("a{sv}", |out| {
                crate::body::array(out, 8, |out| {
                    let mut put = |name: &str, value: &dyn Fn(&mut Vec<u8>)| {
                        crate::media::pad(out, 8);
                        put_str(out, name);
                        value(out);
                    };
                    put("IsStatusNotifierHostRegistered", &yes);
                    put("ProtocolVersion", &version);
                    put("RegisteredStatusNotifierItems", &list);
                });
            }),
            ("Introspect", _) => Body::default().string(ABOUT),
            _ => return self.bus.refuse(message, "org.freedesktop.DBus.Error.UnknownMethod"),
        };
        self.bus.reply(message, &body.signature, &body.bytes)
    }

    /// The app `sender` has an item: `what` is its path, or a name of the
    /// app's own.
    fn registered(&mut self, sender: &str, what: &str) -> Result<(), String> {
        let path = if what.starts_with('/') { what } else { ITEM_PATH };
        let at = (sender.to_string(), path.to_string());
        if self.known(&at).is_none() {
            self.items.push((at.clone(), Known::default()));
            let name = Body::default().string(&format!("{sender}{path}"));
            self.bus.signal(None, WATCHER_PATH, WATCHER, "StatusNotifierItemRegistered", &name)?;
            let whose = Body::default().string(sender);
            let number = self.bus.ask(BUS, BUS_PATH, BUS, "GetConnectionUnixProcessID", &whose)?;
            self.asked.insert(number, (at.clone(), Asked::Pid));
        }
        self.look(&at)
    }

    /// What the item `at` is now, asked for.
    fn look(&mut self, at: &At) -> Result<(), String> {
        let Some(known) = self.known(at) else {
            return Ok(());
        };
        if std::mem::replace(&mut known.asking, true) {
            known.again = true;
            return Ok(());
        }
        self.ask(at, Asked::Properties, PROPERTIES, "GetAll", Body::default().string(ITEM))
    }

    fn heard(&mut self, message: &Message) -> Result<(), String> {
        if message.member == "NameOwnerChanged" {
            if let Some(Value::Str(name)) = message.body.first() {
                self.asked.retain(|_, (at, _)| at.0 != *name);
                for ((bus, path), _) in self.items.extract_if(.., |(at, _)| at.0 == *name).collect::<Vec<_>>() {
                    let left = Body::default().string(&format!("{bus}{path}"));
                    self.bus.signal(None, WATCHER_PATH, WATCHER, "StatusNotifierItemUnregistered", &left)?;
                    self.tell(News::Gone((bus, path)));
                }
            }
            return Ok(());
        }
        self.look(&(message.sender.clone(), message.path.clone()))
    }

    fn answered(&mut self, message: Message) -> Result<(), String> {
        let Some((at, asked)) = self.asked.remove(&message.reply_to) else {
            return Ok(());
        };
        let said = (message.kind == 2).then_some(message.body);
        match asked {
            Asked::Pid => {
                let pid = said.as_ref().and_then(|body| body.first()).and_then(int).unwrap_or(0) as i32;
                if let Some(known) = self.known(&at) {
                    known.item.pid = pid;
                    self.show(&at);
                }
            }
            Asked::Properties => {
                let Some(known) = self.known(&at) else {
                    return Ok(());
                };
                known.asking = false;
                let again = std::mem::take(&mut known.again);
                if let Some([Value::Dict(properties)]) = said.as_deref() {
                    known.item = Item { pid: known.item.pid, ..read(properties) };
                    known.here = true;
                    self.show(&at);
                }
                if again {
                    self.look(&at)?;
                }
            }
            Asked::Layout(first) => {
                let mut lines = Vec::new();
                let mut empty = Vec::new();
                if let Some(root) = said.as_ref().and_then(|body| body.get(1)) {
                    menu_lines(root, &mut lines, &mut empty);
                }
                if first && !empty.is_empty() {
                    // Filled only once they are about to be seen.
                    for id in empty.into_iter().take(20) {
                        self.about_to_show(&at, id)?;
                    }
                    return self.layout(&at, false);
                }
                if lines.is_empty() {
                    return self.activate(&at);
                }
                self.tell(News::Menu(at, lines));
            }
            Asked::Activate if said.is_none() => {
                self.bus.ask(&at.0, &at.1, ITEM, "ContextMenu", &nowhere())?;
            }
            Asked::Activate => {}
            Asked::Ping => self.tell(News::Answers(at)),
        }
        Ok(())
    }

    /// The bridge told of the item `at`, once it is known what it is.
    fn show(&mut self, at: &At) {
        let Some(known) = self.known(at).filter(|known| known.here && known.item.pid != 0) else {
            return;
        };
        let news = if known.item.shown { News::Item(at.clone(), known.item.clone()) } else { News::Gone(at.clone()) };
        self.tell(news);
    }

    // ---- What the bridge orders ------------------------------------------

    fn ordered(&mut self, order: Order) -> Result<(), String> {
        match order {
            Order::Press(at) => match self.known(&at).map(|known| known.item.menu.is_some()) {
                Some(true) => {
                    self.about_to_show(&at, 0)?;
                    self.layout(&at, true)
                }
                Some(false) => self.activate(&at),
                None => Ok(()),
            },
            Order::Ping(at) => self.ask(&at, Asked::Ping, "org.freedesktop.DBus.Peer", "Ping", Body::default()),
            Order::Middle(at) => self.bus.ask(&at.0, &at.1, ITEM, "SecondaryActivate", &nowhere()).map(|_| ()),
            Order::Wheel(at, across, down) => {
                for (by, way) in [(down, "vertical"), (across, "horizontal")] {
                    if by != 0 {
                        // As a wheel counts: 120 a step.
                        let body = whole(Body::default(), by * 120).string(way);
                        self.bus.ask(&at.0, &at.1, ITEM, "Scroll", &body)?;
                    }
                }
                Ok(())
            }
            Order::Chosen(at, id) => {
                if let Some(id) = id {
                    self.event(&at, id, "clicked")?;
                }
                self.event(&at, 0, "closed")
            }
        }
    }

    fn activate(&mut self, at: &At) -> Result<(), String> {
        self.ask(at, Asked::Activate, ITEM, "Activate", nowhere())
    }

    fn about_to_show(&mut self, at: &At, id: i64) -> Result<(), String> {
        let menu = self.known(at).and_then(|known| known.item.menu.clone()).unwrap_or_default();
        self.bus.ask(&at.0, &menu, MENU, "AboutToShow", &whole(Body::default(), id as i32))?;
        self.event(at, id, "opened")
    }

    fn layout(&mut self, at: &At, first: bool) -> Result<(), String> {
        let all = whole(whole(Body::default(), 0), -1).strings([]);
        self.ask(at, Asked::Layout(first), MENU, "GetLayout", all)
    }

    fn event(&mut self, at: &At, id: i64, what: &str) -> Result<(), String> {
        let Some(menu) = self.known(at).and_then(|known| known.item.menu.clone()) else {
            return Ok(());
        };
        let with = |out: &mut Vec<u8>| variant(out, "i", |out| crate::body::number(out, 0));
        // Its time is of no server's clock.
        let body = whole(Body::default(), id as i32).string(what).with("v", with).number(0);
        self.bus.ask(&at.0, &menu, MENU, "Event", &body).map(|_| ())
    }
}

/// One more whole number, below nought or not.
fn whole(body: Body, n: i32) -> Body {
    body.with("i", |out| crate::body::number(out, n as u32))
}

/// Where the pointer is, which no Wayland app is told either.
fn nowhere() -> Body {
    whole(whole(Body::default(), 0), 0)
}

fn int(value: &Value) -> Option<i64> {
    match value {
        Value::Int(n) => Some(*n),
        _ => None,
    }
}

/// An item from its properties.
fn read(properties: &[(Value, Value)]) -> Item {
    let get = |name: &str| properties.iter().find(|(key, _)| key.str() == Some(name)).map(|(_, value)| value);
    let text = |name: &str| get(name).and_then(Value::str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let status = text("Status").unwrap_or_default();
    let folder = text("IconThemePath").map(PathBuf::from);
    let icon = |kind: &str| {
        let named = text(&format!("{kind}Name")).map(|name| Icon::Named(name, folder.clone()));
        let drawn = || largest(get(&format!("{kind}Pixmap"))?);
        (named, drawn())
    };
    let (named, drawn) = match icon("AttentionIcon") {
        (None, None) => icon("Icon"),
        calling if status == "NeedsAttention" => calling,
        _ => icon("Icon"),
    };
    // Pixels are sure to be there; a name may be in no theme here.
    let icon = drawn.or(named).unwrap_or_default();
    let tip = match get("ToolTip") {
        Some(Value::List(parts)) => parts.get(2).and_then(Value::str).map(str::trim).filter(|s| !s.is_empty()),
        _ => None,
    };
    let name = tip.map(str::to_string).or_else(|| text("Title")).or_else(|| text("IconAccessibleDesc"));
    Item {
        id: text("Id").unwrap_or_default(),
        name: name.unwrap_or_default(),
        icon,
        pid: 0,
        menu: text("Menu").filter(|path| path.len() > 1 && path != "/NO_DBUSMENU"),
        shown: status != "Passive",
    }
}

/// The largest of an item's pictures.
fn largest(pictures: &Value) -> Option<Icon> {
    let Value::List(pictures) = pictures else {
        return None;
    };
    let sized = pictures.iter().filter_map(|picture| match picture {
        Value::List(parts) => match parts.as_slice() {
            [Value::Int(w), Value::Int(h), Value::List(bytes)] if *w > 0 && *h > 0 && bytes.len() as i64 == w * h * 4 => {
                Some((*w as usize, *h as usize, bytes))
            }
            _ => None,
        },
        _ => None,
    });
    let (w, h, bytes) = sized.max_by_key(|(w, h, _)| w * h)?;
    Some(Icon::Drawn(w, h, bytes.iter().filter_map(int).map(|byte| byte as u8).collect()))
}

/// The lines of the menu under `node`, a menu in it as its title and its
/// own lines after that; `empty` are those that have none yet.
fn menu_lines(node: &Value, lines: &mut Vec<Line>, empty: &mut Vec<i64>) {
    let Value::List(parts) = node else {
        return;
    };
    let [_, _, Value::List(children)] = parts.as_slice() else {
        return;
    };
    for child in children {
        let Value::List(parts) = child else {
            continue;
        };
        let [Value::Int(id), Value::Dict(properties), Value::List(under)] = parts.as_slice() else {
            continue;
        };
        let get = |name: &str| properties.iter().find(|(key, _)| key.str() == Some(name)).map(|(_, value)| value);
        if get("visible") == Some(&Value::Bool(false)) {
            continue;
        }
        let rule = |lines: &mut Vec<Line>| {
            if lines.last().is_some_and(|line| *line != Line::Rule) {
                lines.push(Line::Rule);
            }
        };
        if get("type").and_then(Value::str) == Some("separator") {
            rule(lines);
            continue;
        }
        let title = without_marks(get("label").and_then(Value::str).unwrap_or(""));
        if title.is_empty() {
            continue;
        }
        let enabled = get("enabled") != Some(&Value::Bool(false));
        let checked = get("toggle-state").and_then(int) == Some(1);
        if get("children-display").and_then(Value::str) == Some("submenu") {
            if under.is_empty() {
                empty.push(*id);
            } else if enabled {
                rule(lines);
                lines.push(Line::Choice { id: *id, title, enabled: false, checked: false });
                menu_lines(child, lines, empty);
                rule(lines);
            }
            continue;
        }
        lines.push(Line::Choice { id: *id, title, enabled, checked });
    }
    if lines.last() == Some(&Line::Rule) {
        lines.pop();
    }
}

/// A title without the line under one of its letters ("_Open").
fn without_marks(label: &str) -> String {
    let mut out = String::new();
    let mut letters = label.trim().chars();
    while let Some(c) = letters.next() {
        match c {
            '_' => out.extend(letters.next()),
            '\t' | '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Value {
        Value::Str(s.into())
    }

    fn line(id: i64, title: &str, enabled: bool, checked: bool) -> Line {
        Line::Choice { id, title: title.into(), enabled, checked }
    }

    fn node(id: i64, properties: &[(&str, Value)], under: Vec<Value>) -> Value {
        let properties = properties.iter().map(|(name, value)| (text(name), value.clone())).collect();
        Value::List(vec![Value::Int(id), Value::Dict(properties), Value::List(under)])
    }

    #[test]
    fn an_item_is_read() {
        let picture = |side: i64, byte: i64| {
            Value::List(vec![Value::Int(side), Value::Int(side), Value::List(vec![Value::Int(byte); (side * side * 4) as usize])])
        };
        let tip = Value::List(vec![text(""), Value::List(vec![]), text("Two messages"), text("")]);
        let mut said = vec![
            (text("Id"), text("chat")),
            (text("Title"), text("Chat")),
            (text("Status"), text("Active")),
            (text("IconName"), text("chat-tray")),
            (text("IconThemePath"), text("/opt/chat/icons")),
            (text("Menu"), text("/MenuBar")),
        ];
        let item = read(&said);
        assert_eq!((item.id.as_str(), item.name.as_str(), item.shown), ("chat", "Chat", true));
        assert_eq!(item.icon, Icon::Named("chat-tray".into(), Some("/opt/chat/icons".into())));
        assert_eq!(item.menu.as_deref(), Some("/MenuBar"));
        said.push((text("IconPixmap"), Value::List(vec![picture(1, 1), picture(2, 2), picture(1, 3)])));
        said.push((text("ToolTip"), tip));
        said[2].1 = text("Passive");
        said[5].1 = text("/");
        let item = read(&said);
        assert_eq!((item.icon, item.name.as_str()), (Icon::Drawn(2, 2, vec![2; 16]), "Two messages"));
        assert!(!item.shown && item.menu.is_none());
    }

    #[test]
    fn a_menu_s_lines_are_read() {
        let sub = ("children-display", text("submenu"));
        let menu = node(0, &[], vec![
            node(1, &[("type", text("separator"))], vec![]),
            node(2, &[("label", text("_Open Chat"))], vec![]),
            node(3, &[("label", text("Snake__case")), ("visible", Value::Bool(false))], vec![]),
            node(4, &[("label", text("Status")), sub.clone()], vec![
                node(5, &[("label", text("Away")), ("toggle-type", text("radio")), ("toggle-state", Value::Int(1))], vec![]),
                node(6, &[("label", text("Do__not")), ("enabled", Value::Bool(false))], vec![]),
            ]),
            node(7, &[("label", text("Later")), sub], vec![]),
            node(8, &[("type", text("separator"))], vec![]),
            node(9, &[("label", text("Quit"))], vec![]),
            node(10, &[("type", text("separator"))], vec![]),
        ]);
        let (mut lines, mut empty) = (Vec::new(), Vec::new());
        menu_lines(&menu, &mut lines, &mut empty);
        assert_eq!(lines, vec![
            line(2, "Open Chat", true, false),
            Line::Rule,
            line(4, "Status", false, false),
            line(5, "Away", true, true),
            line(6, "Do_not", false, false),
            Line::Rule,
            line(9, "Quit", true, false),
        ]);
        assert_eq!(empty, vec![7]);
    }
}

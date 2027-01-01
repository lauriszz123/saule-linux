//! Drag and drop, among Linux apps and between them and the rest.
//!
//! A drag begun in a Wayland app is smithay's (its grab of the pointer or
//! the finger): it is told here which window it is over, as each window's
//! events come by themselves, and one that is begun in is told of the
//! pointer wherever it goes. Files among what is dragged are told to the
//! window manager too (`startDrag`), which draws them and carries them on
//! to an app of the system's, or its Dock. From then on it is the one that
//! says which window here they are over and where they are let go of: its
//! picture of them is what is under the pointer. What is drawn of anything
//! else is the app's own picture, by the pointer.
//!
//! Files the window manager carries, from an app of the system's (Files),
//! come to a Linux app as a drag of the bridge's: it is told where they are
//! (`dragEntered`), the app says whether it takes them there, and so the
//! window manager (`dragSays`).
//!
//! X11's apps are told by `x11_drag.rs`, and files dragged out of one of
//! them come by `x11_out.rs`.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::{Duration, Instant};

use smithay::input::pointer::{ButtonEvent, GrabStartData, MotionEvent};
use smithay::input::Seat;
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::DndAction;
use smithay::reexports::wayland_server::protocol::wl_data_source::WlDataSource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SERIAL_COUNTER;
use smithay::wayland::compositor::{with_states, SurfaceAttributes};
use smithay::wayland::selection::data_device::{
    start_dnd, with_source_metadata, ClientDndGrabHandler, ServerDndGrabHandler, SourceMetadata,
};

use crate::saule::Drags;
use crate::state::{Shell, State};
use crate::x11_drag::Heard;

pub const LIST: &str = "text/uri-list";
/// What files are offered as: to anything that takes files, and as their
/// names to a field.
const FILES: [&str; 4] = [LIST, "text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

/// The left button, Linux's number.
const LEFT: u32 = 0x110;

/// How long an X11 app may take what was let go on it before the app it
/// comes from is told that the drag is over.
const TAKES: Duration = Duration::from_secs(2);

/// A drag begun in a Linux app.
struct Own {
    source: Option<WlDataSource>,
    types: Vec<String>,
    /// The window it began in.
    from: Option<u64>,
    /// Another it is over.
    over: Option<u64>,
    /// Its list of files, coming.
    list: Option<(File, Vec<u8>)>,
    /// The window manager carries it as well, and has said where it is let
    /// go of: it alone knows which window the files are over, as its own
    /// picture of them is what is under the pointer.
    carried: bool,
    given: bool,
    /// The button is let go of, and the window manager is yet to say where
    /// that is, or an X11 app that it has it.
    let_go: Option<Instant>,
}

#[derive(Default)]
pub struct Drag {
    own: Option<Own>,
    /// The files the window manager carries over a window here, or did last:
    /// an app reads them once they are let go.
    files: Vec<String>,
    /// What an app that may not read their folder was given of them.
    given: crate::documents::Share,
    /// They are over one now, and which it is.
    here: bool,
    over_key: Option<u64>,
    /// The window manager's drag as smithay has it is on.
    grabbed: bool,
    /// What the keys held ask for: "copy", "move" or "".
    wish: String,
    /// Whether the app under it takes it, and to do what.
    accepts: bool,
    how: &'static str,
    told: Option<String>,
    /// The window manager waits to hear what became of them.
    owed: bool,
    /// What became of the last drag begun here.
    last: &'static str,
    /// The picture the app draws of what is dragged, and where its corner is
    /// from the pointer.
    pub icon: Option<(WlSurface, (i32, i32))>,
}

impl Drag {
    pub fn reading_fd(&self) -> Option<i32> {
        self.own.as_ref()?.list.as_ref().map(|(file, _)| file.as_raw_fd())
    }

    /// `surface` was drawn anew: where the picture's corner went, if it is it.
    pub fn moved_icon(&mut self, surface: &WlSurface) {
        if let Some((_, corner)) = self.icon.as_mut().filter(|(icon, _)| icon == surface) {
            let by = with_states(surface, |states| states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take());
            if let Some(by) = by {
                *corner = (corner.0 + by.x, corner.1 + by.y);
            }
        }
    }

    /// Something is let go on an app that has not said that it has it.
    pub fn waits(&self) -> bool {
        self.own.as_ref().is_some_and(|own| own.let_go.is_some())
    }

    fn how(&self) -> &'static str {
        if self.accepts { self.how } else { "" }
    }
}

fn named(action: DndAction) -> &'static str {
    match action {
        a if a.contains(DndAction::Copy) => "copy",
        a if a.contains(DndAction::Move) => "move",
        // It asks, itself.
        a if a.contains(DndAction::Ask) => "copy",
        _ => "",
    }
}

/// The action for a drop of those there are, `wish` before what the app
/// would rather.
pub fn action_for(wish: &str, available: DndAction, preferred: DndAction) -> DndAction {
    let wished = match wish {
        "copy" => DndAction::Copy,
        "move" => DndAction::Move,
        _ => DndAction::empty(),
    };
    if !wished.is_empty() && available.contains(wished) {
        return wished;
    }
    smithay::wayland::selection::data_device::default_action_chooser(available, preferred)
}

/// The paths of the files a list of links names; none where any of them is
/// no file of this computer's.
pub fn paths_in(list: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for link in list.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let Some(path) = link.strip_prefix("file://").and_then(|rest| rest.find('/').map(|at| &rest[at..])) else {
            return Vec::new();
        };
        let mut bytes = Vec::new();
        let mut rest = path.as_bytes();
        while let [first, after @ ..] = rest {
            let digits = after.get(..2).filter(|_| *first == b'%').and_then(|two| std::str::from_utf8(two).ok());
            let decoded = digits.and_then(|two| u8::from_str_radix(two, 16).ok());
            bytes.push(decoded.unwrap_or(*first));
            rest = if decoded.is_some() { &after[2..] } else { after };
        }
        match String::from_utf8(bytes) {
            Ok(path) => paths.push(path),
            Err(_) => return Vec::new(),
        }
    }
    paths
}

/// The links of `paths`, a line each.
pub fn links_to(paths: &[String]) -> String {
    let mut list = String::new();
    for path in paths {
        list.push_str("file://");
        for byte in path.bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~!$&'()*+,;=:@".contains(&byte) {
                list.push(byte as char);
            } else {
                list.push_str(&format!("%{byte:02X}"));
            }
        }
        list.push_str("\r\n");
    }
    list
}

impl State {
    fn drag_types(&self) -> Vec<String> {
        match &self.drag.own {
            Some(own) => own.types.clone(),
            None => FILES.map(String::from).to_vec(),
        }
    }

    // ---- A drag begun in a Linux app -------------------------------------

    /// The pointer is at (`x`, `y`) of window `at`, in pixels, where a drag
    /// may be on: whether it was, and is told of it.
    pub(crate) fn dragged_to(&mut self, at: usize, x: f64, y: f64) -> bool {
        // The window manager says where its own is.
        if self.drag.here && self.drag.own.is_none() {
            return true;
        }
        let key = self.windows[at].key;
        let Some(own) = self.drag.own.as_mut().filter(|own| own.let_go.is_none()) else {
            return self.drag.own.is_some();
        };
        if own.from != Some(key) {
            if own.over.replace(key) != Some(key) {
                self.drag.how = "";
            }
        } else if own.over.is_some() {
            // Told of it as well, and not under the pointer.
            return true;
        }
        self.drag_at(at, x, y);
        true
    }

    /// The pointer has left window `at`: whether a drag is on.
    pub(crate) fn drag_left_window(&mut self, at: usize) -> bool {
        let key = self.windows[at].key;
        let Some(own) = self.drag.own.as_mut() else {
            return self.drag.here;
        };
        if own.over == Some(key) {
            own.over = None;
            self.drag.how = "";
            self.x11.drag_left();
            self.drag_nowhere();
        }
        true
    }

    fn drag_at(&mut self, at: usize, x: f64, y: f64) {
        self.hold.at = (x, y);
        if let Shell::X11(window) = &self.windows[at].toplevel {
            let id = window.window_id();
            self.drag_nowhere();
            self.under = Some(self.windows[at].key);
            let types = self.drag_types();
            let wish = self.drag.wish.clone();
            self.x11.drag_over(id, (x as i32, y as i32), &types, &wish);
            return;
        }
        self.x11.drag_left();
        self.motion(at, x, y);
    }

    /// Smithay's drag is over no window of its own.
    fn drag_nowhere(&mut self) {
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        if self.touch.down {
            return self.finger_moved(None, (-1.0, -1.0));
        }
        let pointer = self.pointer.clone();
        pointer.motion(self, None, &MotionEvent { location: (-1.0, -1.0).into(), serial, time });
        pointer.frame(self);
    }

    /// The button is let go: whether that waits for an X11 app to have taken
    /// what is let go on it.
    pub(crate) fn drag_let_go(&mut self) -> bool {
        let Some(own) = self.drag.own.as_mut() else {
            return false;
        };
        if own.let_go.is_some() {
            return true;
        }
        if own.carried && !own.given || self.x11.drag_dropped() {
            own.let_go = Some(Instant::now());
            return true;
        }
        false
    }

    /// The files of an app here are carried over window `at`, in points.
    fn own_files_at(&mut self, at: usize, x: f64, y: f64) {
        let key = self.windows[at].key;
        let Some(own) = self.drag.own.as_mut() else {
            return;
        };
        let over = Some(key).filter(|_| own.from != Some(key));
        if std::mem::replace(&mut own.over, over) != over {
            self.drag.how = "";
        }
        self.drag_at(at, x * self.scale, y * self.scale);
    }

    /// And let go of there, the button up already.
    fn own_files_given(&mut self) {
        if self.drag.own.as_ref().is_none_or(|own| own.let_go.is_none()) {
            return;
        }
        if !self.x11.drag_dropped() {
            self.release();
        }
    }

    /// What was let go on an X11 app is taken, or not in time: the app it is
    /// from is told that the drag is over.
    pub fn drag_due(&mut self) {
        for each in self.display.take_drags() {
            self.carried(each);
        }
        self.read_list();
        let waits = self.drag.own.as_ref().and_then(|own| own.let_go);
        if waits.is_some_and(|since| since.elapsed() >= TAKES) {
            self.x11_drag_done("");
        }
    }

    pub(crate) fn release(&mut self) {
        if self.finger_up() {
            return;
        }
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        let state = smithay::backend::input::ButtonState::Released;
        let pointer = self.pointer.clone();
        pointer.button(self, &ButtonEvent { serial, time, button: LEFT, state });
        pointer.frame(self);
    }

    /// The list of files a drag has, as it comes: the window manager is told
    /// once it is whole.
    fn read_list(&mut self) {
        let Some(own) = self.drag.own.as_mut() else {
            return;
        };
        let Some((file, bytes)) = own.list.as_mut() else {
            return;
        };
        let mut part = [0; 16 * 1024];
        loop {
            match file.read(&mut part) {
                Ok(0) => break,
                Ok(n) if bytes.len() + n < 1 << 20 => bytes.extend_from_slice(&part[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                _ => {
                    own.list = None;
                    return;
                }
            }
        }
        let paths = paths_in(&String::from_utf8_lossy(bytes));
        own.list = None;
        if paths.is_empty() || own.let_go.is_some() {
            return;
        }
        own.carried = true;
        // The window manager draws them.
        self.drag.icon = None;
        self.cursors.again();
        self.carry(&paths);
    }

    /// The window manager carries the files `paths` from here on.
    pub(crate) fn carry(&mut self, paths: &[String]) {
        let Some(first) = paths.first() else {
            return;
        };
        let label = match paths.len() {
            1 => first.trim_end_matches('/').rsplit('/').next().unwrap_or(first).to_string(),
            n => format!("{n} items"),
        };
        // Only this account can look: a folder is said to be one.
        let folder = |path: &String| !path.ends_with('/') && std::path::Path::new(path).is_dir();
        let paths = paths.iter().map(|path| if folder(path) { format!("{path}/") } else { path.clone() });
        self.display.start_drag(paths.collect(), &label);
    }

    // ---- Files the window manager carries --------------------------------

    fn carried(&mut self, said: Drags) {
        match said {
            Drags::Entered(id, paths, x, y, wish) => {
                self.drag.wish = wish;
                self.drag.told = None;
                let at = self.windows.iter().position(|w| self.display.id(w.key) == Some(id));
                if self.drag.own.is_some() {
                    // Begun here: smithay's own has it.
                    if let Some(at) = at {
                        self.own_files_at(at, x, y);
                        self.drag.over_key = Some(self.windows[at].key);
                    }
                } else {
                    self.drag_ungrab();
                    self.drag.here = at.is_some();
                    self.drag.files = paths;
                    self.drag.given = Default::default();
                    self.drag.over_key = at.map(|at| self.windows[at].key);
                    self.files_at(x, y);
                }
                self.say_how();
            }
            Drags::Moved(x, y, wish) => {
                self.drag.wish = wish;
                if self.drag.own.is_none() {
                    self.files_at(x, y);
                } else if let Some(at) = self.drag.over_key.and_then(|key| self.by_key(key)) {
                    self.own_files_at(at, x, y);
                }
            }
            Drags::Full(id, on) => {
                let found = self.windows.iter().find(|w| self.display.id(w.key) == Some(id));
                if let Some(shell) = found.map(|w| w.toplevel.clone()) {
                    self.fullscreen(shell, on);
                }
            }
            Drags::Left => {
                self.drag.over_key = None;
                if let Some(at) = self.drag.own.as_ref().and_then(|own| self.by_key(own.over?)) {
                    self.drag_left_window(at);
                }
                if self.drag.own.is_none() {
                    self.x11.drag_left();
                    self.drag_ungrab();
                    self.drag.here = false;
                }
            }
            Drags::Dropped(paths, x, y) => {
                self.drag.owed = true;
                if let Some(own) = self.drag.own.as_mut() {
                    // The button is let go of too, in a moment or already.
                    own.given = true;
                    if let Some(at) = self.drag.over_key.and_then(|key| self.by_key(key)) {
                        self.own_files_at(at, x, y);
                    }
                    return self.own_files_given();
                }
                if !self.drag.here {
                    let how = std::mem::take(&mut self.drag.last);
                    return self.drag_done(how);
                }
                self.drag.files = paths;
                self.files_at(x, y);
                self.drag.here = false;
                crate::documents::let_go(&self.drag.given);
                if self.drag.grabbed {
                    self.drag.grabbed = false;
                    // The end of the drag: `ServerDndGrabHandler::dropped`.
                    self.release();
                } else if !self.x11.drag_dropped() {
                    self.drag_done("");
                }
            }
            Drags::Ended => {
                // Let go of where nothing here is, or not at all.
                if let Some(own) = self.drag.own.as_mut() {
                    own.carried = false;
                    if own.let_go.is_some() {
                        self.drag_nowhere();
                        self.x11_drag_done("");
                    }
                }
            }
        }
    }

    /// The files are at (`x`, `y`) of the window they are over, in points.
    fn files_at(&mut self, x: f64, y: f64) {
        let Some(at) = self.drag.over_key.and_then(|key| self.by_key(key)).filter(|_| self.drag.here) else {
            return;
        };
        let (px, py) = (x * self.scale, y * self.scale);
        if matches!(self.windows[at].toplevel, Shell::Xdg(_)) && !self.drag.grabbed {
            self.drag.grabbed = true;
            self.drag.accepts = false;
            self.drag.how = "";
            let start = GrabStartData { focus: None, button: LEFT, location: (x, y).into() };
            let metadata = SourceMetadata {
                mime_types: FILES.map(String::from).to_vec(),
                dnd_action: DndAction::Copy | DndAction::Move,
            };
            let (dh, seat) = (self.dh.clone(), self.seat.clone());
            start_dnd(&dh, &seat, self, SERIAL_COUNTER.next_serial(), Some(start), None, metadata);
        }
        self.drag_at(at, px, py);
    }

    /// The bridge's own drag ended with nothing let go.
    fn drag_ungrab(&mut self) {
        if std::mem::take(&mut self.drag.grabbed) {
            self.drag_nowhere();
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
            let pointer = self.pointer.clone();
            pointer.unset_grab(self, serial, time);
        }
    }

    fn say_how(&mut self) {
        let how = self.drag.how();
        let told = self.drag.told.as_deref();
        let carried = self.drag.here || self.drag.own.as_ref().is_some_and(|own| own.carried);
        if carried && told != Some(how) {
            self.drag.told = Some(how.to_string());
            self.display.drag_says(how);
        }
    }

    fn drag_done(&mut self, how: &str) {
        if std::mem::take(&mut self.drag.owed) {
            self.display.drag_done(how);
        }
    }

    // ---- X11's apps ------------------------------------------------------

    pub(crate) fn x11_drag_heard(&mut self, heard: Heard) {
        match heard {
            Heard::How(how) => {
                self.drag.accepts = true;
                self.drag.how = match how.as_str() {
                    "copy" => "copy",
                    "move" => "move",
                    "link" => "link",
                    _ => "",
                };
                self.say_how();
            }
            Heard::Done(how) => self.x11_drag_done(&how),
        }
    }

    fn x11_drag_done(&mut self, how: &str) {
        self.x11.drag_left();
        self.drag_done(how);
        if self.drag.own.as_mut().and_then(|own| own.let_go.take()).is_some() {
            // The app it is from hears that nothing came of it: what it
            // would do for a move, X11's have no way to be told.
            self.release();
        }
    }

    /// An X11 app wants what is dragged.
    pub(crate) fn x11_drag_asked(&mut self, e: smithay::reexports::x11rb::protocol::xproto::SelectionRequestEvent) {
        let Some(kind) = self.x11.drag_asked(&e) else {
            return;
        };
        match self.drag.own.as_ref().and_then(|own| own.source.clone()) {
            Some(source) => {
                if let Some((read, write)) = crate::clipboard::pipe() {
                    crate::clipboard::waits(&read, true);
                    use std::os::fd::AsFd;
                    source.send(kind, write.as_fd());
                    crate::x11_drag::give_from(e, read);
                }
            }
            None => {
                if let Some((read, write)) = crate::clipboard::pipe() {
                    crate::clipboard::waits(&read, true);
                    self.give_files(&kind, write);
                    crate::x11_drag::give_from(e, read);
                }
            }
        }
    }

    /// The files carried written to `to`, where the app they are over may
    /// open them.
    fn give_files(&self, kind: &str, to: OwnedFd) {
        let written: fn(&[String]) -> String = if kind == LIST { links_to } else { |paths| paths.join("\n") };
        let over = self.drag.over_key.and_then(|key| self.by_key(key));
        match over.and_then(|at| crate::apps::flatpak_of(self.windows[at].pid?)) {
            Some(app) => crate::documents::give(&self.drag.given, app, self.drag.files.clone(), written, to),
            None => crate::clipboard::give(&written(&self.drag.files), to),
        }
    }
}

impl ClientDndGrabHandler for State {
    fn started(&mut self, source: Option<WlDataSource>, icon: Option<WlSurface>, _seat: Seat<State>) {
        self.drag_ungrab();
        let types = source.as_ref().and_then(|s| with_source_metadata(s, |data| data.mime_types.clone()).ok()).unwrap_or_default();
        let list = source.as_ref().filter(|_| types.iter().any(|t| t == LIST)).and_then(|source| {
            use std::os::fd::AsFd;
            let (read, write) = crate::clipboard::pipe()?;
            source.send(LIST.into(), write.as_fd());
            Some((read, Vec::new()))
        });
        self.drag.accepts = true;
        self.drag.how = "";
        self.drag.wish.clear();
        self.drag.over_key = None;
        self.drag.icon = icon.map(|icon| (icon, (0, 0)));
        self.cursors.again();
        self.drag.own = Some(Own { source, types, from: self.under, over: None, list, carried: false, given: false, let_go: None });
    }

    fn dropped(&mut self, _target: Option<WlSurface>, validated: bool, _seat: Seat<State>) {
        self.drag.own = None;
        self.drag.icon = None;
        self.cursors.again();
        self.drag.last = if validated { self.drag.how() } else { "" };
        if self.drag.owed {
            let how = std::mem::take(&mut self.drag.last);
            self.drag_done(how);
        }
    }
}

impl ServerDndGrabHandler for State {
    fn accept(&mut self, kind: Option<String>, _seat: Seat<State>) {
        self.drag.accepts = kind.is_some();
        self.say_how();
    }

    fn action(&mut self, action: DndAction, _seat: Seat<State>) {
        self.drag.how = named(action);
        self.say_how();
    }

    fn dropped(&mut self, _seat: Seat<State>) {
        let how = self.drag.how();
        self.drag_done(how);
    }

    fn send(&mut self, kind: String, fd: OwnedFd, _seat: Seat<State>) {
        self.give_files(&kind, fd);
    }
}

impl State {
    /// An app says what it would do with what is dragged over it.
    pub(crate) fn drag_action(&mut self, available: DndAction, preferred: DndAction) -> DndAction {
        let action = action_for(&self.drag.wish, available, preferred);
        if self.drag.own.is_some() {
            self.drag.how = named(action);
            self.say_how();
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_read_from_their_links_and_back() {
        let list = "# from a file manager\r\nfile:///home/ada/A%20b%25.txt\r\nfile://localhost/tmp/%C4%85\r\n";
        let paths = paths_in(list);
        assert_eq!(paths, ["/home/ada/A b%.txt", "/tmp/ą"]);
        assert_eq!(links_to(&paths), "file:///home/ada/A%20b%25.txt\r\nfile:///tmp/%C4%85\r\n");
        assert_eq!(paths_in("file:///a%2\r\n"), ["/a%2"]);
        // A page's picture, and one file among them is not enough.
        assert!(paths_in("https://example.org/a.png").is_empty());
        assert!(paths_in("file:///a\r\nhttps://example.org/a.png").is_empty());
    }

    #[test]
    fn the_keys_held_choose_what_a_drop_does() {
        let both = DndAction::Copy | DndAction::Move;
        assert_eq!(action_for("", both, DndAction::Move), DndAction::Move);
        assert_eq!(action_for("copy", both, DndAction::Move), DndAction::Copy);
        assert_eq!(action_for("move", DndAction::Copy, DndAction::Copy), DndAction::Copy);
        assert_eq!(named(action_for("", DndAction::empty(), DndAction::empty())), "");
    }
}

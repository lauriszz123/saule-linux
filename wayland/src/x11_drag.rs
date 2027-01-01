//! What is dragged onto an X11 app's window, told as X has it (XDND): the
//! bridge is the app it comes from. Smithay knows of drags among Wayland's
//! apps alone.
//!
//! The app under the pointer is told what there is (`XdndEnter`), where it
//! is (`XdndPosition`), and says whether it takes it there (`XdndStatus`);
//! the next place is told once it has. Let go (`XdndDrop`), it asks for it
//! as for a paste, and says when it has it (`XdndFinished`).

use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::errors::ReplyError;
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, PropMode, SelectionNotifyEvent,
    SelectionRequestEvent, WindowClass, SELECTION_NOTIFY_EVENT,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::reexports::x11rb::{self, CURRENT_TIME};

use crate::x11::X11;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        XdndAware, XdndSelection, XdndEnter, XdndPosition, XdndStatus, XdndLeave, XdndDrop, XdndFinished,
        XdndTypeList, XdndActionCopy, XdndActionMove, XdndActionLink, TARGETS,
    }
}

/// The version of XDND spoken, the last there is.
const VERSION: u32 = 5;

/// The most an app is given by a drag: what fits a property.
const MOST: usize = 4 << 20;

/// What X11 apps are told of a drag.
pub struct Dragging {
    /// The bridge's own window, which it comes from.
    own: u32,
    atoms: Atoms,
    /// What it can be had as.
    types: Vec<String>,
    /// What the keys held ask for: "copy", "move" or "".
    pub wish: String,
    over: Option<Over>,
}

struct Over {
    window: u32,
    /// Told a place, and not answered yet; and where it went meanwhile.
    waiting: bool,
    next: Option<(i32, i32)>,
    /// What the app would do with it ("" for nothing).
    how: String,
    dropped: bool,
}

impl Dragging {
    /// Whether `window` is the one it comes from.
    pub fn is(&self, window: u32) -> bool {
        self.own == window
    }
}

/// What an X11 app says of a drag.
#[derive(Debug, PartialEq)]
pub enum Heard {
    /// What letting go would do.
    How(String),
    /// What became of what was let go.
    Done(String),
}

impl X11 {
    /// Something that can be had as `types` is at (`x`, `y`) of the X11
    /// window `window`: false where its app takes nothing.
    pub fn drag_over(&mut self, window: u32, (x, y): (i32, i32), types: &[String], wish: &str) -> bool {
        if self.dragging.as_ref().and_then(|d| d.over.as_ref()).is_some_and(|over| over.window != window) {
            self.drag_left();
        }
        let mut dragging = self.dragging.take();
        let mut taken = false;
        self.on_x(|connection| {
            taken = drag_over(connection, &mut dragging, window, (x, y), types, wish)?;
            Ok(())
        });
        self.dragging = dragging;
        taken
    }

    /// It is over none of X11's windows any more.
    pub fn drag_left(&mut self) {
        let Some((over, own, leave)) = self.dragging.as_mut().and_then(|d| Some((d.over.take()?, d.own, d.atoms.XdndLeave))) else {
            return;
        };
        if !over.dropped {
            self.on_x(|x| say(x, over.window, leave, [own, 0, 0, 0, 0]));
        }
    }

    /// It is let go: false where the app under it does not take it, which
    /// is then told that it is gone.
    pub fn drag_dropped(&mut self) -> bool {
        let taken = self.dragging.as_mut().and_then(|d| {
            let over = d.over.as_mut().filter(|over| !over.how.is_empty())?;
            over.dropped = true;
            Some((over.window, d.own, d.atoms.XdndDrop))
        });
        let Some((window, own, drop)) = taken else {
            self.drag_left();
            return false;
        };
        self.on_x(|x| say(x, window, drop, [own, 0, CURRENT_TIME, 0, 0]));
        true
    }

    /// The message `e` to a window of the bridge's own, if it is of a drag.
    pub fn drag_heard(&mut self, e: &ClientMessageEvent) -> Option<Heard> {
        let dragging = self.dragging.as_mut()?;
        let (own, atoms) = (dragging.own, dragging.atoms);
        let data = e.data.as_data32();
        let over = dragging.over.as_mut().filter(|over| over.window == data[0])?;
        let named = |action: u32| {
            let name = match action {
                a if a == atoms.XdndActionMove => "move",
                a if a == atoms.XdndActionLink => "link",
                _ => "copy",
            };
            name.to_string()
        };
        if e.type_ == atoms.XdndStatus {
            over.waiting = false;
            over.how = if data[1] & 1 == 1 { named(data[4]) } else { String::new() };
            let how = over.how.clone();
            if let Some(at) = over.next.take().filter(|_| !over.dropped) {
                over.waiting = true;
                let (window, action) = (over.window, action(&atoms, &dragging.wish));
                self.on_x(|x| place(x, &atoms, own, window, at, action));
            }
            return Some(Heard::How(how));
        }
        if e.type_ == atoms.XdndFinished && over.dropped {
            // Versions before the fifth say nothing of how it went.
            let how = if data[1] & 1 == 1 { named(data[2]) } else { over.how.clone() };
            dragging.over = None;
            return Some(Heard::Done(how));
        }
        None
    }

    /// An app asks for what is dragged: as which type, where it is not
    /// answered already.
    pub fn drag_asked(&mut self, e: &SelectionRequestEvent) -> Option<String> {
        let dragging = self.dragging.as_ref().filter(|d| e.selection == d.atoms.XdndSelection)?;
        let (targets, types) = (dragging.atoms.TARGETS, dragging.types.clone());
        let mut wanted = None;
        self.on_x(|x| {
            if e.target == targets {
                let mut list = vec![targets];
                for kind in &types {
                    list.push(x.intern_atom(false, kind.as_bytes())?.reply()?.atom);
                }
                x.change_property32(PropMode::REPLACE, e.requestor, e.property, AtomEnum::ATOM, &list)?;
                return answer(x, e, e.property);
            }
            let name = x.get_atom_name(e.target)?.reply()?.name;
            let name = String::from_utf8_lossy(&name).into_owned();
            if types.contains(&name) {
                wanted = Some(name);
                return Ok(());
            }
            answer(x, e, x11rb::NONE)
        });
        wanted
    }
}

/// The app that asked `e` given what comes from `from`, in a thread: the app
/// that has it writes it in its own time.
pub fn give_from(e: SelectionRequestEvent, mut from: std::fs::File) {
    let _ = std::thread::Builder::new().name("x11 drop".into()).spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        let _ = (&mut from).take(MOST as u64 + 1).read_to_end(&mut bytes);
        let display = crate::x11_server::display();
        if let Ok((x, _)) = RustConnection::connect(display.as_deref()) {
            let _ = give(&x, &e, &bytes);
            // Until the server has it.
            let _ = x.get_input_focus().map(|asked| asked.reply());
        }
    });
}

fn give(x: &RustConnection, e: &SelectionRequestEvent, bytes: &[u8]) -> Result<(), ReplyError> {
    if bytes.is_empty() || bytes.len() > MOST {
        return answer(x, e, x11rb::NONE);
    }
    x.change_property8(PropMode::REPLACE, e.requestor, e.property, e.target, bytes)?;
    answer(x, e, e.property)
}

fn answer(x: &RustConnection, e: &SelectionRequestEvent, property: u32) -> Result<(), ReplyError> {
    let said = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: e.time,
        requestor: e.requestor,
        selection: e.selection,
        target: e.target,
        property,
    };
    x.send_event(false, e.requestor, EventMask::NO_EVENT, said)?;
    Ok(x.flush()?)
}

fn action(atoms: &Atoms, wish: &str) -> u32 {
    if wish == "move" { atoms.XdndActionMove } else { atoms.XdndActionCopy }
}

pub fn say(x: &RustConnection, window: u32, what: u32, data: [u32; 5]) -> Result<(), ReplyError> {
    x.send_event(false, window, EventMask::NO_EVENT, ClientMessageEvent::new(32, window, what, data))?;
    Ok(())
}

/// The windows are at the root's corner: what is so far in one is as far on
/// the screen.
fn place(x: &RustConnection, atoms: &Atoms, own: u32, window: u32, (px, py): (i32, i32), action: u32) -> Result<(), ReplyError> {
    let at = ((px.max(0) as u32) << 16) | (py.max(0) as u32 & 0xffff);
    say(x, window, atoms.XdndPosition, [own, 0, at, CURRENT_TIME, action])
}

fn drag_over(
    x: &RustConnection,
    dragging: &mut Option<Dragging>,
    window: u32,
    at: (i32, i32),
    types: &[String],
    wish: &str,
) -> Result<bool, ReplyError> {
    if dragging.is_none() {
        let atoms = Atoms::new(x)?.reply()?;
        let own = x.generate_id().map_err(|_| x11rb::errors::ConnectionError::UnknownError)?;
        let root = x.setup().roots[0].root;
        x.create_window(0, own, root, -10, -10, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new())?;
        *dragging = Some(Dragging { own, atoms, types: Vec::new(), wish: String::new(), over: None });
    }
    let Some(d) = dragging.as_mut() else {
        return Ok(false);
    };
    d.wish = wish.to_string();
    let act = action(&d.atoms, wish);
    if let Some(over) = d.over.as_mut() {
        if over.waiting {
            over.next = Some(at);
        } else if !over.dropped {
            over.waiting = true;
            place(x, &d.atoms, d.own, window, at, act)?;
        }
        return Ok(true);
    }
    let aware = x.get_property(false, window, d.atoms.XdndAware, AtomEnum::ANY, 0, 1)?.reply()?;
    let Some(theirs) = aware.value32().and_then(|mut v| v.next()) else {
        return Ok(false);
    };
    if d.types != types {
        d.types = types.to_vec();
    }
    x.set_selection_owner(d.own, d.atoms.XdndSelection, CURRENT_TIME)?;
    let mut kinds = Vec::new();
    for kind in types {
        kinds.push(x.intern_atom(false, kind.as_bytes())?.reply()?.atom);
    }
    x.change_property32(PropMode::REPLACE, d.own, d.atoms.XdndTypeList, AtomEnum::ATOM, &kinds)?;
    let first = |i: usize| kinds.get(i).copied().unwrap_or(0);
    let version = theirs.min(VERSION) << 24 | u32::from(kinds.len() > 3);
    say(x, window, d.atoms.XdndEnter, [d.own, version, first(0), first(1), first(2)])?;
    place(x, &d.atoms, d.own, window, at, act)?;
    d.over = Some(Over { window, waiting: true, next: None, how: String::new(), dropped: false });
    Ok(true)
}

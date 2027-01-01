//! Files dragged out of an X11 app's window.
//!
//! An X11 app looks for what is under the pointer among X's own windows,
//! which are all at the corner of its screen (`x11.rs`): out of its window
//! it found nothing, or another app's window that is somewhere else on the
//! screen. So once the pointer is out of the window the drag began in, a
//! window of the bridge's that is not seen lies over all of them, and what
//! is dragged is over that.
//!
//! Are they files, they are taken there, as by any app they are let go on,
//! and the window manager carries them on (`startDrag`), to an app of the
//! system's, Wayland's or X11's alike. The button is let go of for the app
//! alone, which is done with them then. Anything else is not taken, and
//! comes back to its window with the pointer.

use std::time::{Duration, Instant};

use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::errors::{ConnectionError, ReplyError};
use smithay::reexports::x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask, SelectionNotifyEvent as Owned};
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt, CreateWindowAux, PropMode, SelectionNotifyEvent, StackMode,
    WindowClass,
};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::reexports::x11rb::{self, CURRENT_TIME};

use crate::drag::{paths_in, LIST};
use crate::state::{Shell, State};
use crate::x11::X11;
use crate::x11_drag::{say, Atoms};

/// As large as an X window can be, so over all of them.
const ALL: u16 = 32767;

/// The bridge's window over the others.
pub struct Out {
    window: u32,
    atoms: Atoms,
    list: u32,
    here: u32,
    shown: bool,
    /// When the button was let go of out there: its app says so next.
    ended: Option<Instant>,
}

/// How long that may take, until the other windows have the pointer again.
const SAYS: Duration = Duration::from_millis(300);

/// A drag begun in an X11 app's window.
#[derive(Default)]
pub struct Pull {
    /// The window, by its key.
    from: u64,
    /// The app's own for the drag, once it is over the bridge's.
    source: u32,
    /// It waits to hear whether what it drags is taken.
    waits: bool,
    files: Files,
}

#[derive(Default, PartialEq)]
enum Files {
    #[default]
    Unknown,
    Asked,
    Here(Vec<String>),
    /// What is dragged is none.
    None,
    /// The window manager has them.
    Carried,
}

/// Hear on `x` of each drag that begins: its app takes the selection.
pub fn listen(x: &RustConnection) -> Result<(), ReplyError> {
    x.xfixes_query_version(5, 0)?.reply()?;
    let selection = x.intern_atom(false, b"XdndSelection")?.reply()?.atom;
    x.xfixes_select_selection_input(x.setup().roots[0].root, selection, SelectionEventMask::SET_SELECTION_OWNER)?;
    Ok(())
}

fn made(x: &RustConnection) -> Result<Out, ReplyError> {
    let atoms = Atoms::new(x)?.reply()?;
    let atom = |name: &str| -> Result<u32, ReplyError> { Ok(x.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let window = x.generate_id().map_err(|_| ConnectionError::UnknownError)?;
    let look = CreateWindowAux::new().override_redirect(1);
    x.create_window(0, window, x.setup().roots[0].root, 0, 0, ALL, ALL, 0, WindowClass::INPUT_ONLY, 0, &look)?;
    x.change_property32(PropMode::REPLACE, window, atoms.XdndAware, AtomEnum::ATOM, &[5])?;
    Ok(Out { window, atoms, list: atom(LIST)?, here: atom("SAULE_DRAGGED")?, shown: false, ended: None })
}

impl X11 {
    /// Whether the X11 window `id` is the one over the others.
    pub fn is_out(&self, id: u32) -> bool {
        self.out.as_ref().is_some_and(|out| out.window == id)
    }

    /// The bridge's window over the others, or not: there by the time the
    /// app next hears where the pointer is.
    fn cover(&mut self, over: bool) {
        if self.out.as_ref().is_some_and(|out| out.shown) == over {
            return;
        }
        let mut out = self.out.take();
        if let Some(out) = out.as_mut() {
            out.ended = None;
        }
        self.on_x(|x| {
            if out.is_none() {
                out = Some(made(x)?);
            }
            let Some(out) = out.as_mut() else {
                return Ok(());
            };
            if over {
                x.configure_window(out.window, &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE))?;
                x.map_window(out.window)?;
            } else {
                x.unmap_window(out.window)?;
            }
            out.shown = over;
            x.get_input_focus()?.reply()?;
            Ok(())
        });
        self.out = out;
    }

    /// The app is told whether what it drags is taken.
    fn say_taken(&mut self, source: u32, taken: bool) {
        let Some((window, atoms)) = self.out.as_ref().map(|out| (out.window, out.atoms)) else {
            return;
        };
        let action = if taken { atoms.XdndActionCopy } else { x11rb::NONE };
        self.on_x(|x| {
            // Told of each place: bit 1.
            say(x, source, atoms.XdndStatus, [window, u32::from(taken) | 2, 0, 0, action])?;
            x.get_input_focus()?.reply()?;
            Ok(())
        });
    }
}

impl State {
    /// An app took the selection drags have: one begins, where a button or
    /// a finger is down on a window of X11's.
    pub(crate) fn x11_pulls(&mut self, e: Owned) {
        let own = self.x11.dragging.as_ref().is_some_and(|dragging| dragging.is(e.owner));
        let from = self.pointed.or(self.under).and_then(|key| self.by_key(key));
        let from = from.filter(|at| matches!(self.windows[*at].toplevel, Shell::X11(_)));
        if own || e.owner == x11rb::NONE || !(self.hold.pressed || self.touch.down) {
            return;
        }
        self.x11.pull = from.map(|at| Pull { from: self.windows[at].key, ..Pull::default() });
    }

    /// The pointer is at (`x`, `y`) of window `at`, before its app is told.
    pub(crate) fn x11_pulled_to(&mut self, at: usize, x: f64, y: f64) {
        let Some(pull) = self.x11.pull.as_ref().filter(|pull| pull.from == self.windows[at].key) else {
            let ended = self.x11.out.as_ref().and_then(|out| out.ended);
            if ended.is_some_and(|when| when.elapsed() >= SAYS) {
                self.x11.cover(false);
            }
            return;
        };
        let Shell::X11(window) = &self.windows[at].toplevel else {
            return;
        };
        let size = window.geometry().size;
        let outside = x < 0.0 || y < 0.0 || x >= f64::from(size.w) || y >= f64::from(size.h);
        let over = outside && pull.files != Files::Carried;
        self.x11.cover(over);
    }

    /// The button is let go: whether the app was told so before.
    pub(crate) fn x11_pull_ends(&mut self) -> bool {
        match self.x11.pull.take() {
            Some(pull) if pull.files == Files::Carried => {
                self.x11.cover(false);
                true
            }
            _ => {
                if let Some(out) = self.x11.out.as_mut().filter(|out| out.shown) {
                    out.ended = Some(Instant::now());
                }
                false
            }
        }
    }

    /// The message `e`, if it is to the window over the others.
    pub(crate) fn x11_out_heard(&mut self, e: &ClientMessageEvent) -> bool {
        let Some(out) = self.x11.out.as_ref().filter(|out| out.window == e.window) else {
            return false;
        };
        let (window, atoms, list, here) = (out.window, out.atoms, out.list, out.here);
        let data = e.data.as_data32();
        let source = data[0];
        if e.type_ == atoms.XdndEnter {
            let mut kinds = data[2..].to_vec();
            self.x11.on_x(|x| {
                if data[1] & 1 == 1 {
                    let all = x.get_property(false, source, atoms.XdndTypeList, AtomEnum::ATOM, 0, 1000)?.reply()?;
                    kinds = all.value32().map(Iterator::collect).unwrap_or_default();
                }
                if kinds.contains(&list) {
                    x.convert_selection(window, atoms.XdndSelection, list, here, CURRENT_TIME)?;
                }
                Ok(())
            });
            if let Some(pull) = self.x11.pull.as_mut().filter(|pull| pull.files == Files::Unknown) {
                pull.source = source;
                pull.files = if kinds.contains(&list) { Files::Asked } else { Files::None };
            }
        } else if e.type_ == atoms.XdndPosition {
            if let Some(pull) = self.x11.pull.as_mut() {
                pull.source = source;
                pull.waits = true;
            }
            self.x11_pull_said();
        } else if e.type_ == atoms.XdndLeave {
            if let Some(pull) = self.x11.pull.as_mut() {
                pull.waits = false;
            } else {
                self.x11.cover(false);
            }
        } else if e.type_ == atoms.XdndDrop {
            let taken = self.x11.pull.as_ref().is_some_and(|pull| pull.files == Files::Carried);
            let action = if taken { atoms.XdndActionCopy } else { x11rb::NONE };
            self.x11.on_x(|x| say(x, source, atoms.XdndFinished, [window, u32::from(taken), action, 0, 0]));
            self.x11.cover(false);
        }
        true
    }

    /// The list of files asked for is here.
    pub(crate) fn x11_out_given(&mut self, e: &SelectionNotifyEvent) {
        let Some(out) = self.x11.out.as_ref().filter(|out| out.window == e.requestor) else {
            return;
        };
        let (window, here) = (out.window, out.here);
        let mut list = Vec::new();
        if e.property != x11rb::NONE {
            self.x11.on_x(|x| {
                list = x.get_property(true, window, here, AtomEnum::ANY, 0, 1 << 18)?.reply()?.value;
                Ok(())
            });
        }
        // Some end it with a zero, as C does.
        let paths = paths_in(String::from_utf8_lossy(&list).trim_end_matches('\0'));
        if let Some(pull) = self.x11.pull.as_mut().filter(|pull| pull.files == Files::Asked) {
            pull.files = if paths.is_empty() { Files::None } else { Files::Here(paths) };
            self.x11_pull_said();
        }
    }

    /// Whether what is dragged is taken, said once it is known what it is.
    fn x11_pull_said(&mut self) {
        let Some(pull) = self.x11.pull.as_mut().filter(|pull| pull.waits && !matches!(pull.files, Files::Unknown | Files::Asked)) else {
            return;
        };
        pull.waits = false;
        let source = pull.source;
        let paths = match std::mem::replace(&mut pull.files, Files::Carried) {
            Files::Here(paths) => paths,
            before => {
                pull.files = before;
                let carried = pull.files == Files::Carried;
                return self.x11.say_taken(source, carried);
            }
        };
        self.x11.say_taken(source, true);
        // Let go of here, for the app: the window manager has them.
        self.release();
        self.carry(&paths);
    }
}

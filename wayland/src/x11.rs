//! X11 apps, through Xwayland: their windows shown as any other app's.
//!
//! A program that draws only for X11 (Dolphin's Flatpak, Wine, older
//! games) opens its windows on an X server, Xwayland, which shows each one
//! as a surface of its own here. Each X11 window that asks to be shown is
//! a window of the window manager's (`State::x11_shown`); the menus,
//! lists and tooltips an app puts over its window (override-redirect
//! windows) are drawn in the window they belong to, as an xdg app's
//! popups are.
//!
//! Xwayland itself is `x11_server.rs`'s.
//!
//! Every X11 window is placed at the top left of the X screen: each is
//! drawn in a window of its own, so where it is in X's space only says
//! where its menus are, against it.

use std::io::Write;
use std::os::fd::{AsRawFd, OwnedFd};
use std::time::Instant;

use smithay::delegate_xwayland_shell;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Client;
use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::errors::ReplyError;
use smithay::reexports::x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, InputFocus, PropMode, Property, WindowClass,
};
use smithay::reexports::x11rb::protocol::Event;
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::wrapper::ConnectionExt as _;
use smithay::reexports::x11rb::{self, CURRENT_TIME};
use smithay::utils::{Logical, Rectangle, Size};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::settings::Value;
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWaylandClientData, XwmHandler};

use crate::clipboard;
use crate::look::Look;
use crate::state::{Asked, Shell, State};
use crate::x11_server::display;

/// How an X11 window is to have the keyboard (ICCCM 4.1.7), from its two
/// hints: whether it wants to be given it (`WM_HINTS`), and whether it is
/// to be offered it (`WM_TAKE_FOCUS`).
///
/// An app that only takes offers puts the keyboard on a window of its own
/// (Java's do, TLauncher): given it too, that window lost it, and what was
/// typed went nowhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Focusing {
    given: bool,
    offered: bool,
}

impl Focusing {
    fn of(input: bool, takes: bool) -> Focusing {
        Focusing { given: input, offered: takes }
    }
}

/// What an app says of its window before it is shown (`_NET_WM_STATE`).
#[derive(Clone, Copy, Debug, Default)]
pub struct First {
    pub modal: bool,
    pub fullscreen: bool,
    pub maximised: bool,
}

pub fn first(window: &X11Surface) -> First {
    window.user_data().get::<First>().copied().unwrap_or_default()
}

/// Xwayland's side of the bridge.
#[derive(Default)]
pub struct X11 {
    /// Its connection to the window manager has ended.
    pub ended: bool,
    /// The bridge as X's window manager, once Xwayland is ready.
    wm: Option<X11Wm>,
    /// A connection of the bridge's own to the X server, which gives an
    /// X11 window the keyboard: Smithay does so only for a focus of its own
    /// kind, and the bridge's is a surface.
    focus: Option<RustConnection>,
    /// The atom `_NET_ACTIVE_WINDOW`.
    active: Option<u32>,
    /// The window X's keyboard was last given or offered to.
    had: Option<u32>,
    /// What is dragged over X11's windows (`x11_drag.rs`).
    pub dragging: Option<crate::x11_drag::Dragging>,
    /// What is dragged out of one of them (`x11_out.rs`).
    pub out: Option<crate::x11_out::Out>,
    pub pull: Option<crate::x11_out::Pull>,
    /// Xwayland as an app of the bridge's own.
    pub client: Option<Client>,
}

/// Hear on `x` what apps ask of the window manager, by messages to the root
/// window: the name of the one there is an ear for.
fn listen(x: &RustConnection) -> Option<u32> {
    let look = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
    x.change_window_attributes(x.setup().roots.first()?.root, &look).ok()?;
    let _ = crate::x11_out::listen(x);
    Some(x.intern_atom(false, b"_NET_ACTIVE_WINDOW").ok()?.reply().ok()?.atom)
}

/// How large X11 apps are to draw at `scale`, as GTK reads it: its windows
/// that many times as large, whole ones, and text by the rest; and the text
/// of apps that know nothing of the first.
///
/// And that text is smoothed, which Java's own toolkit does only where it
/// is said.
fn dpi(scale: f64) -> Vec<(String, Value)> {
    let times = scale.floor().max(1.0);
    let dots = |scale: f64| (96.0 * 1024.0 * scale).round() as i32;
    let number = |name: &str, n: i32| (name.to_string(), Value::Integer(n));
    let text = |name: &str, text: &str| (name.to_string(), Value::String(text.into()));
    vec![
        number("Gdk/WindowScalingFactor", times as i32),
        number("Gdk/UnscaledDPI", dots(scale / times)),
        number("Xft/DPI", dots(scale)),
        number("Xft/Antialias", 1),
        number("Xft/Hinting", 1),
        text("Xft/HintStyle", "hintslight"),
        text("Xft/RGBA", "none"),
    ]
}

impl X11 {
    /// What `window`'s app says of it before it is shown, read once
    /// (`first`): Smithay reads none of it, and writes over it.
    pub fn read_first(&mut self, window: &X11Surface) {
        let mut said = First::default();
        self.on_x(|x| {
            let atom = |name: &[u8]| -> Result<u32, ReplyError> { Ok(x.intern_atom(false, name)?.reply()?.atom) };
            let state = x.get_property(false, window.window_id(), atom(b"_NET_WM_STATE")?, AtomEnum::ATOM, 0, 32)?.reply()?;
            let atoms: Vec<u32> = state.value32().map(Iterator::collect).unwrap_or_default();
            said.modal = atoms.contains(&atom(b"_NET_WM_STATE_MODAL")?);
            said.fullscreen = atoms.contains(&atom(b"_NET_WM_STATE_FULLSCREEN")?);
            said.maximised = atoms.contains(&atom(b"_NET_WM_STATE_MAXIMIZED_VERT")?)
                && atoms.contains(&atom(b"_NET_WM_STATE_MAXIMIZED_HORZ")?);
            Ok(())
        });
        window.user_data().insert_if_missing(|| said);
    }

    /// X's keyboard to `window`, which has it here: given it, or offered
    /// it, as its app asks (`Focusing`).
    pub fn focus(&mut self, window: &X11Surface) {
        let id = window.window_id();
        self.had = Some(id);
        self.on_x(|x| {
            let atom = |name: &[u8]| -> Result<u32, ReplyError> { Ok(x.intern_atom(false, name)?.reply()?.atom) };
            let (protocols, take) = (atom(b"WM_PROTOCOLS")?, atom(b"WM_TAKE_FOCUS")?);
            let asked = x.get_property(false, id, protocols, AtomEnum::ATOM, 0, 32)?.reply()?;
            let takes = asked.value32().is_some_and(|mut atoms| atoms.any(|a| a == take));
            let input = window.hints().and_then(|hints| hints.input).unwrap_or(true);
            let how = Focusing::of(input, takes);
            if how.given {
                x.set_input_focus(InputFocus::POINTER_ROOT, id, CURRENT_TIME)?;
            }
            if how.offered {
                let offer = ClientMessageEvent::new(32, id, protocols, [take, CURRENT_TIME, 0, 0, 0]);
                x.send_event(false, id, EventMask::NO_EVENT, offer)?;
            }
            Ok(())
        });
    }

    /// X's keyboard taken from `window`, which no longer has it here.
    /// Nothing where another X11 window has been given it since.
    pub fn unfocus(&mut self, window: &X11Surface) {
        if self.had == Some(window.window_id()) {
            self.had = None;
            self.on_x(|x| Ok(x.set_input_focus(InputFocus::NONE, x11rb::NONE, CURRENT_TIME).map(|_| ())?));
        }
    }

    /// Xwayland is started, as `client`, on a screen of `scale`.
    pub fn started(&mut self, client: Client, scale: f64) {
        self.client = Some(client);
        self.counts_in(scale);
    }

    /// Xwayland is ready, and `wm` its window manager.
    pub fn ready(&mut self, wm: X11Wm, scale: f64, look: &Look) {
        self.wm = Some(wm);
        self.tell_settings(scale, look);
    }

    /// Whether an app is connected to the X server, with a window or not:
    /// anyone but this process and the server itself.
    pub fn used(&self) -> bool {
        use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
        let every = ClientIdSpec { client: 0, mask: ClientIdMask::LOCAL_CLIENT_PID };
        let asked = display().and_then(|display| {
            let (x, _) = RustConnection::connect(Some(&display)).ok()?;
            let reply = x.res_query_client_ids(&[every]).ok()?.reply();
            reply.ok()
        });
        let app = |pid: &[u32]| pid.first().is_some_and(|pid| *pid != std::process::id());
        asked.is_none_or(|reply| reply.ids.iter().any(|of| of.spec.client != 0 && app(&of.value)))
    }

    /// What the X server says on that connection comes by.
    pub fn fd(&self) -> Option<i32> {
        self.focus.as_ref().map(|x| x.stream().as_raw_fd())
    }

    /// What apps said since the last time that Smithay passes over: that a
    /// window is to be brought to the front (`_NET_ACTIVE_WINDOW`), and of
    /// what is dragged over them.
    fn asked_for(&mut self) -> Vec<Event> {
        let mut asked = Vec::new();
        while let Some(x) = &self.focus {
            match x.poll_for_event() {
                Ok(Some(
                    e @ (Event::ClientMessage(_)
                    | Event::SelectionRequest(_)
                    | Event::SelectionNotify(_)
                    | Event::XfixesSelectionNotify(_)),
                )) => asked.push(e),
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => self.focus = None,
            }
        }
        asked
    }

    /// `what` done on the bridge's own connection to X, made where there
    /// is none. A window gone meanwhile is an answer like another; a
    /// connection that fails is made again the next time.
    pub(crate) fn on_x(&mut self, what: impl FnOnce(&RustConnection) -> Result<(), ReplyError>) {
        // Not one that would start Xwayland, and be waited for here.
        if self.focus.is_none() && self.wm.is_some() && !self.ended {
            let Some(display) = display() else {
                return;
            };
            self.focus = RustConnection::connect(Some(&display)).ok().map(|(connection, _)| connection);
            self.active = self.focus.as_ref().and_then(listen);
            // Its window went with the connection before.
            self.dragging = None;
            self.out = None;
        }
        let Some(connection) = &self.focus else {
            return;
        };
        let done = what(connection);
        if matches!(done, Err(ReplyError::ConnectionError(_))) || connection.flush().is_err() {
            self.focus = None;
        }
    }

    /// What was copied (or marked) elsewhere offered to X11 apps, as `types`.
    pub fn offer(&mut self, target: SelectionTarget, types: Vec<String>) {
        if let Some(wm) = self.wm.as_mut() {
            let _ = wm.new_selection(target, Some(types));
        }
    }

    /// Whether Xwayland is told of the screen as one of `scale` pixels to a
    /// point: what is said to it is multiplied by that.
    pub fn counts_in(&self, scale: f64) {
        if let Some(data) = self.client.as_ref().and_then(|c| c.get_data::<XWaylandClientData>()) {
            data.compositor_state.set_client_scale(scale);
        }
    }

    /// Tell X11 apps how large to draw (`scale.rs`), and where a title bar
    /// of their own has its buttons, which GTK 4 reads nowhere else on X11,
    /// and whether things move there.
    pub fn tell_settings(&mut self, scale: f64, look: &Look) {
        if let Some(wm) = self.wm.as_mut() {
            let buttons = ("Gtk/DecorationLayout".to_string(), Value::String(look.layout().into()));
            let moving = ("Gtk/EnableAnimations".to_string(), Value::Integer(i32::from(!look.still)));
            let _ = wm.set_xsettings(dpi(scale).into_iter().chain([buttons, moving]));
            self.on_x(|x| {
                let root = x.setup().roots[0].root;
                let text = format!("Xft.dpi:\t{}\n", (96.0 * scale).round());
                x.change_property8(PropMode::REPLACE, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, text.as_bytes())?;
                Ok(())
            });
        }
    }

    /// The window `window` over the other X11 windows: what X tells
    /// apps that ask which of theirs is on top.
    pub fn raise(&mut self, window: &X11Surface) {
        if let Some(wm) = self.wm.as_mut() {
            let _ = wm.raise_window(window);
        }
    }
}

/// What an X11 app copied or marked, asked of it as `mime` and written to
/// `to`, in a thread: the app answers in its own time, and what is large
/// comes in parts (INCR), each once the one before is taken.
///
/// On a connection of its own: Smithay's own way gives text only, reading
/// where an app put the rest a second time, when it is gone.
pub fn fetch(target: SelectionTarget, mime: String, to: OwnedFd) {
    let _ = std::thread::Builder::new().name("x11 paste".into()).spawn(move || {
        let _ = fetched(target, &mime, &mut std::fs::File::from(to));
    });
}

/// How long an app that says nothing more is waited for.
const ANSWERS: std::time::Duration = std::time::Duration::from_secs(5);

fn fetched(target: SelectionTarget, mime: &str, to: &mut impl Write) -> Result<(), Box<dyn std::error::Error>> {
    let (x, screen) = RustConnection::connect(Some(&display().ok_or("no X server")?))?;
    let atom = |name: &str| -> Result<u32, ReplyError> { Ok(x.intern_atom(false, name.as_bytes())?.reply()?.atom) };
    let selection = atom(if clipboard::is_clipboard(target) { "CLIPBOARD" } else { "PRIMARY" })?;
    // As Smithay names them (`new_selection`).
    let kind = atom(match mime {
        "text/plain;charset=utf-8" => "UTF8_STRING",
        "text/plain" => "TEXT",
        other => other,
    })?;
    let (here, incr) = (atom("SAULE_PASTE")?, atom("INCR")?);
    let own = x.generate_id()?;
    let look = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    x.create_window(0, own, x.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &look)?;
    x.convert_selection(own, selection, kind, here, CURRENT_TIME)?;
    x.flush()?;
    let whole = u32::MAX / 4;
    let mut parts = false;
    loop {
        let came = match next_event(&x)? {
            Event::SelectionNotify(e) if e.property == x11rb::NONE => return Ok(()),
            Event::SelectionNotify(_) => true,
            Event::PropertyNotify(e) => parts && e.atom == here && e.state == Property::NEW_VALUE,
            _ => false,
        };
        if !came {
            continue;
        }
        let part = x.get_property(true, own, here, AtomEnum::ANY, 0, whole)?.reply()?;
        x.flush()?;
        if part.type_ == incr {
            parts = true;
        } else if part.value.is_empty() {
            return Ok(());
        } else {
            to.write_all(&part.value)?;
            if !parts {
                return Ok(());
            }
        }
    }
}

/// The next event of `x`, waited for as long as an app may take.
fn next_event(x: &RustConnection) -> Result<Event, Box<dyn std::error::Error>> {
    let until = Instant::now() + ANSWERS;
    loop {
        if let Some(event) = x.poll_for_event()? {
            return Ok(event);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("no answer".into());
        }
        let mut fd = libc::pollfd { fd: x.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: one pollfd over a descriptor `x` holds open.
        unsafe { libc::poll(&mut fd, 1, left.as_millis() as i32 + 1) };
    }
}

/// The folder `at`, made where it is not there, open to everyone with
/// only a file's owner removing it (1777, as /tmp).
pub fn sockets_folder(at: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if !at.is_dir() {
        std::fs::create_dir_all(at)?;
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o1777))?;
    }
    Ok(())
}

/// Where an X11 window over another (a menu) is in that one's window:
/// from both their places on the X screen.
pub fn over(popup: Rectangle<i32, Logical>, window: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    Rectangle::new(popup.loc - window.loc, popup.size)
}

/// The size an X11 window is shown at first: the one it asked for,
/// where it asked for one.
pub fn first_size(asked: Rectangle<i32, Logical>, otherwise: (i32, i32)) -> (i32, i32) {
    if asked.size.w > 0 && asked.size.h > 0 {
        (asked.size.w, asked.size.h)
    } else {
        otherwise
    }
}

/// Whether an X11 window may be resized: not one whose app fixes its size,
/// the least and the most it may be being the same (a loading screen).
pub fn resizable(window: &X11Surface) -> bool {
    !fixed(window.min_size(), window.max_size())
}

/// Whether an X11 window is a dialog that says which window it is of.
pub fn of_another(window: &X11Surface) -> bool {
    use smithay::xwayland::xwm::WmWindowType::Dialog;
    window.window_type() == Some(Dialog) && window.is_transient_for().is_some()
}

/// Whether an X11 window is one shown as an app starts, or a small one of
/// its tools: with no bar where it asked for none.
pub fn passing(window: &X11Surface) -> bool {
    use smithay::xwayland::xwm::WmWindowType::{Notification, Splash, Toolbar, Tooltip, Utility};
    matches!(window.window_type(), Some(Notification | Splash | Toolbar | Tooltip | Utility))
}

/// Whether an X11 window is a menu, a list or a tooltip that its app leaves
/// to the window manager to place.
pub fn over_window(window: &X11Surface) -> bool {
    use smithay::xwayland::xwm::WmWindowType::{DropdownMenu, PopupMenu, Tooltip};
    matches!(window.window_type(), Some(DropdownMenu | PopupMenu | Tooltip))
}

/// Whether the least and the most a window may be are one size.
pub fn fixed(least: Option<Size<i32, Logical>>, most: Option<Size<i32, Logical>>) -> bool {
    least.is_some_and(|size| size.w > 0 && size.h > 0) && least == most
}

/// `size` pixels in points of `scale` pixels, whole ones, as a window is
/// asked for in.
pub fn points(size: (i32, i32), scale: f64) -> (i32, i32) {
    let side = |pixels: i32| ((f64::from(pixels) / scale).round() as i32).max(1);
    (side(size.0), side(size.1))
}

/// The size a window is, given `size` by the window manager: the one its
/// app fixed where that is as good as it, whole points being a pixel or
/// two off, and otherwise the one given (the whole screen's).
pub fn given(size: (i32, i32), fixed: Option<(i32, i32)>) -> (i32, i32) {
    let near = |a: i32, b: i32| (a - b).abs() <= 2;
    fixed.filter(|own| near(own.0, size.0) && near(own.1, size.1)).unwrap_or(size)
}

impl State {
    /// X11 windows whose apps asked for them brought to the front.
    pub fn x11_due(&mut self) {
        for event in self.x11.asked_for() {
            let e = match event {
                Event::SelectionRequest(e) => {
                    self.x11_drag_asked(e);
                    continue;
                }
                Event::SelectionNotify(e) => {
                    self.x11_out_given(&e);
                    continue;
                }
                Event::XfixesSelectionNotify(e) => {
                    self.x11_pulls(e);
                    continue;
                }
                Event::ClientMessage(e) => e,
                _ => continue,
            };
            if self.x11_out_heard(&e) {
                continue;
            }
            if Some(e.type_) != self.x11.active {
                if let Some(heard) = self.x11.drag_heard(&e) {
                    self.x11_drag_heard(heard);
                }
                continue;
            }
            let id = e.window;
            let asked = |w: &crate::state::Window| matches!(&w.toplevel, Shell::X11(x) if x.window_id() == id);
            if let Some(at) = self.windows.iter().position(asked) {
                self.come(at, false);
            }
        }
    }
}

impl XwmHandler for State {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.x11.wm.as_mut().expect("X asks only once its window manager is there")
    }

    /// An X11 app pastes: one that has the keyboard may, as with Wayland's.
    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        self.x11.had.is_some()
    }

    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime: String, fd: OwnedFd) {
        self.paste(clipboard::From::X11, selection, mime, fd);
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        if clipboard::is_clipboard(selection) {
            self.copied(clipboard::From::X11, &mime_types);
        } else {
            self.marked(clipboard::From::X11, mime_types);
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        if clipboard::is_clipboard(selection) {
            self.x11_copy_gone();
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        self.x11.ended = true;
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if window.set_mapped(true).is_ok() {
            self.x11_shown(window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        if !self.x11.is_out(window.window_id()) {
            self.x11_popup(window);
        }
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_gone(&window);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_gone(&window);
    }

    /// Before it is shown, a window has the size it asks for; after, the
    /// one the window manager gives it, told it again, unless its app
    /// fixes its size (`x11_resized`).
    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _x: Option<i32>,
        _y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        if self.x11_has(&window) {
            let now = window.geometry().size;
            let size = (w.map_or(now.w, |w| w as i32), h.map_or(now.h, |h| h as i32));
            self.x11_resized(&window, size);
            return;
        }
        let mut asked = window.geometry();
        asked.loc = (0, 0).into();
        if let Some(w) = w {
            asked.size.w = w as i32;
        }
        if let Some(h) = h {
            asked.size.h = h as i32;
        }
        let _ = window.configure(asked);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        self.x11_moved(&window);
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        if matches!(property, WmWindowProperty::Title | WmWindowProperty::Class) {
            self.x11_named(&window);
        }
        if property == WmWindowProperty::TransientFor {
            self.x11_parented(&window);
        }
        // Its size no longer fixed, as when a game's window may be resized
        // once the game is loaded; or fixed only now, as GTK 4 fixes a
        // little window's just after it is shown.
        if property == WmWindowProperty::NormalHints {
            if resizable(&window) {
                let size = window.geometry().size;
                self.x11_resized(&window, (size.w, size.h));
            } else if let Some(size) = window.min_size() {
                self.x11_fixed(&window, (size.w, size.h));
            }
        }
        // Its frame asked for, or no longer (`draws_own_frame`).
        if property == WmWindowProperty::MotifHints {
            if let Some(surface) = window.wl_surface() {
                self.x11_reframed(&surface);
            }
        }
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen(window, true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_fullscreen(window, false);
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.asked(&Shell::X11(window), Asked::Minimise);
    }

    // Never told it is maximised, an app asks the same each time: the
    // window manager's zoom, in and out.
    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.asked(&Shell::X11(window), Asked::Zoom);
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.asked(&Shell::X11(window), Asked::Unzoom);
    }

    // Windows are sized by the window manager alone; one is moved when
    // its app's own title bar is dragged (one drawing its frame).
    fn resize_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32, _edge: ResizeEdge) {}

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        self.asked(&Shell::X11(window), Asked::Move);
    }
}

impl XWaylandShellHandler for State {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell
    }

    fn surface_associated(&mut self, _xwm: XwmId, surface: WlSurface, window: X11Surface) {
        self.x11_associated(&window, surface);
    }
}

delegate_xwayland_shell!(State);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_is_drawn_where_it_is_against_its_window() {
        let window = Rectangle::new((0, 0).into(), (800, 600).into());
        let menu = Rectangle::new((12, 30).into(), (200, 300).into());
        assert_eq!(over(menu, window), menu);
        // A window X has somewhere else: the menu where it is against it.
        let moved = Rectangle::new((100, 50).into(), (800, 600).into());
        let menu = Rectangle::new((112, 80).into(), (200, 300).into());
        assert_eq!(over(menu, moved), Rectangle::new((12, 30).into(), (200, 300).into()));
    }

    #[test]
    fn the_sockets_folder_is_made_open_to_all() {
        use std::os::unix::fs::PermissionsExt;
        let at = std::env::temp_dir().join(format!("saule-x11-{}", std::process::id())).join(".X11-unix");
        sockets_folder(&at).unwrap();
        assert_eq!(std::fs::metadata(&at).unwrap().permissions().mode() & 0o7777, 0o1777);
        // There already: left as it is.
        sockets_folder(&at).unwrap();
        let _ = std::fs::remove_dir_all(at.parent().unwrap());
    }

    #[test]
    fn a_window_has_one_frame_the_window_manager_s_where_the_app_lets_it() {
        use crate::state::draws_own_frame;
        // Wayland: one that asks for the window manager's, or takes it
        // when told, has it; one that asks to draw its own (an Electron
        // app's), or speaks of neither (GTK with a header bar), draws it.
        assert!(!draws_own_frame(false, Some(false), false));
        assert!(draws_own_frame(false, Some(true), false));
        assert!(draws_own_frame(false, None, false));
        // X11: the window manager's, unless the app asked for none.
        assert!(!draws_own_frame(true, None, false));
        assert!(draws_own_frame(true, None, true));
    }

    #[test]
    fn a_window_is_shown_at_the_size_it_asked_for() {
        let asked = Rectangle::new((40, 40).into(), (640, 528).into());
        assert_eq!(first_size(asked, (800, 560)), (640, 528));
        assert_eq!(first_size(Rectangle::default(), (800, 560)), (800, 560));
    }

    #[test]
    fn a_fixed_window_is_as_many_pixels_as_its_app_draws() {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
            for own in [(240, 114), (1050, 655), (622, 90)] {
                let (w, h) = points(own, scale);
                let told = |points: i32| (f64::from(points) * scale + 0.5).floor() as i32;
                assert_eq!(given((told(w), told(h)), Some(own)), own, "at {scale}");
            }
        }
        assert_eq!(given((1920, 1080), Some((240, 114))), (1920, 1080));
        assert_eq!(given((300, 143), None), (300, 143));
    }

    #[test]
    fn a_size_is_fixed_where_the_least_and_the_most_are_one() {
        let size = |w: i32, h: i32| Some(Size::from((w, h)));
        assert!(fixed(size(240, 114), size(240, 114)));
        assert!(!fixed(size(240, 114), size(800, 600)));
        assert!(!fixed(size(240, 114), None));
        assert!(!fixed(None, None));
        assert!(!fixed(size(0, 0), size(0, 0)));
    }

    #[test]
    fn the_keyboard_is_given_or_offered_as_the_app_asks() {
        // Java's windows, and Wine's.
        assert_eq!(Focusing::of(false, true), Focusing { given: false, offered: true });
        assert_eq!(Focusing::of(true, true), Focusing { given: true, offered: true });
        assert_eq!(Focusing::of(true, false), Focusing { given: true, offered: false });
        assert_eq!(Focusing::of(false, false), Focusing { given: false, offered: false });
    }
}

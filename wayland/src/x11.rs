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
//! Xwayland is started with the first Linux app opened (`start`), not
//! with the bridge: it takes memory, which a computer only gives where an
//! app may want it. Its sockets are there from the moment it is started,
//! so an app opened then finds them, and is answered once it is ready.
//!
//! Every X11 window is placed at the top left of the X screen: each is
//! drawn in a window of its own, so where it is in X's space only says
//! where its menus are, against it.

use std::os::fd::OwnedFd;
use std::process::Stdio;
use std::sync::OnceLock;

use smithay::delegate_xwayland_shell;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::errors::ReplyError;
use smithay::reexports::x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, InputFocus};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::reexports::x11rb::{self, CURRENT_TIME};
use smithay::utils::{Logical, Rectangle, Size};
use smithay::wayland::selection::SelectionTarget;
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

use crate::clipboard;
use crate::state::{Asked, Shell, State};

/// The X display apps are told (`DISPLAY`), once Xwayland is started.
static DISPLAY: OnceLock<String> = OnceLock::new();

/// Where X11 apps open their windows (":0"), once Xwayland is started.
pub fn display() -> Option<&'static str> {
    DISPLAY.get().map(String::as_str)
}

/// Is Xwayland installed (the `xwayland` package).
pub fn installed() -> bool {
    crate::apps::found("Xwayland").is_some_and(|path| path.is_file())
}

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

/// Xwayland's side of the bridge.
#[derive(Default)]
pub struct X11 {
    started: bool,
    /// The bridge as X's window manager, once Xwayland is ready.
    wm: Option<X11Wm>,
    /// A connection of the bridge's own to the X server, which gives an
    /// X11 window the keyboard: Smithay does so only for a focus of its own
    /// kind, and the bridge's is a surface.
    focus: Option<RustConnection>,
    /// The window X's keyboard was last given or offered to.
    had: Option<u32>,
    /// The loop copied text comes through.
    events: Option<LoopHandle<'static, State>>,
}

impl X11 {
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

    /// `what` done on the bridge's own connection to X, made where there
    /// is none. A window gone meanwhile is an answer like another; a
    /// connection that fails is made again the next time.
    fn on_x(&mut self, what: impl FnOnce(&RustConnection) -> Result<(), ReplyError>) {
        if self.focus.is_none() {
            let Some(display) = display() else {
                return;
            };
            self.focus = RustConnection::connect(Some(display)).ok().map(|(connection, _)| connection);
        }
        let Some(connection) = &self.focus else {
            return;
        };
        let done = what(connection);
        if matches!(done, Err(ReplyError::ConnectionError(_))) || connection.flush().is_err() {
            self.focus = None;
        }
    }

    /// Text copied elsewhere offered to X11 apps, as `types`.
    pub fn offer(&mut self, types: Vec<String>) {
        if let Some(wm) = self.wm.as_mut() {
            let _ = wm.new_selection(SelectionTarget::Clipboard, Some(types));
        }
    }

    /// The X11 app that copied asked for it as `mime`, written to `to`.
    pub fn ask(&mut self, mime: String, to: OwnedFd) -> bool {
        match (self.wm.as_mut(), self.events.clone()) {
            (Some(wm), Some(events)) => wm.send_selection(SelectionTarget::Clipboard, mime, to, events).is_ok(),
            _ => false,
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

/// Start Xwayland, where it is installed and not started yet: its socket
/// at once, the window manager once it says it is ready. `drawing`: what
/// apps are told of where they draw (`gpu.rs`), told Xwayland too.
pub fn start(state: &mut State, handle: &LoopHandle<'static, State>, drawing: &[(&str, &str)]) {
    if state.x11.started || !installed() {
        return;
    }
    state.x11.started = true;
    // Where X's sockets are (and Flatpak looks for them, to give a
    // sandboxed app its display): open to all, as /tmp is. Smithay makes
    // the sockets, not the folder.
    if let Err(e) = sockets_folder(std::path::Path::new(X11_SOCKETS)) {
        eprintln!("saule-wayland: X11 apps have no folder for X's sockets: {e}");
        return;
    }
    let env: Vec<(String, String)> = drawing.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let spawned = XWayland::spawn(&state.dh, None, env, true, Stdio::null(), Stdio::inherit(), |_| ());
    let (xwayland, client) = match spawned {
        Ok(spawned) => spawned,
        Err(e) => {
            eprintln!("saule-wayland: Xwayland could not be started: {e}");
            return;
        }
    };
    let _ = DISPLAY.set(format!(":{}", xwayland.display_number()));
    let wm_handle = handle.clone();
    let inserted = handle.insert_source(xwayland, move |event, _, state: &mut State| match event {
        XWaylandEvent::Ready { x11_socket, display_number } => {
            match X11Wm::start_wm(wm_handle.clone(), x11_socket, client.clone()) {
                Ok(wm) => {
                    state.x11.wm = Some(wm);
                    state.x11.events = Some(wm_handle.clone());
                    // What was copied before X11 apps could be told.
                    state.x11_copy_gone();
                    eprintln!("saule-wayland: X11 apps open at :{display_number} (Xwayland)");
                }
                Err(e) => eprintln!("saule-wayland: X11 apps have no window manager: {e}"),
            }
        }
        XWaylandEvent::Error => eprintln!("saule-wayland: Xwayland ended as it started"),
    });
    if let Err(e) = inserted {
        eprintln!("saule-wayland: Xwayland is not listened to: {e}");
    }
}

const X11_SOCKETS: &str = "/tmp/.X11-unix";

/// The folder `at`, made where it is not there, open to everyone with
/// only a file's owner removing it (1777, as /tmp).
fn sockets_folder(at: &std::path::Path) -> std::io::Result<()> {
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

impl XwmHandler for State {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.x11.wm.as_mut().expect("X asks only once its window manager is there")
    }

    /// An X11 app pastes: one that has the keyboard may, as with Wayland's.
    fn allow_selection_access(&mut self, _xwm: XwmId, selection: SelectionTarget) -> bool {
        clipboard::is_clipboard(selection) && self.x11.had.is_some()
    }

    fn send_selection(&mut self, _xwm: XwmId, _selection: SelectionTarget, _mime_type: String, fd: OwnedFd) {
        clipboard::give(self.copied_text(), fd);
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        if clipboard::is_clipboard(selection) {
            self.copied(clipboard::From::X11, &mime_types);
        }
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        if clipboard::is_clipboard(selection) {
            self.x11_copy_gone();
        }
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if window.set_mapped(true).is_ok() {
            self.x11_shown(window);
        }
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_popup(window);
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
        // Its size no longer fixed, as when a game's window may be resized
        // once the game is loaded.
        if property == WmWindowProperty::NormalHints && resizable(&window) {
            let size = window.geometry().size;
            self.x11_resized(&window, (size.w, size.h));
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
        self.asked(&Shell::X11(window), Asked::Zoom);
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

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

use std::process::Stdio;
use std::sync::OnceLock;

use smithay::delegate_xwayland_shell;
use smithay::reexports::calloop::LoopHandle;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::x11rb::connection::Connection;
use smithay::reexports::x11rb::protocol::xproto::{ConnectionExt, InputFocus};
use smithay::reexports::x11rb::rust_connection::RustConnection;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState};
use smithay::xwayland::xwm::{Reorder, ResizeEdge, WmWindowProperty, XwmId};
use smithay::xwayland::{X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler};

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
}

impl X11 {
    /// X's keyboard to the window `id`, which has it here.
    pub fn focus(&mut self, id: u32) {
        if self.focus.is_none() {
            let Some(display) = display() else {
                return;
            };
            self.focus = RustConnection::connect(Some(display)).ok().map(|(connection, _)| connection);
        }
        let Some(connection) = &self.focus else {
            return;
        };
        let given = connection
            .set_input_focus(InputFocus::POINTER_ROOT, id, smithay::reexports::x11rb::CURRENT_TIME)
            .is_ok();
        if !given || connection.flush().is_err() {
            self.focus = None;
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

impl XwmHandler for State {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.x11.wm.as_mut().expect("X asks only once its window manager is there")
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
    /// one the window manager gives it, told it again.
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
            let _ = window.configure(None);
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
}

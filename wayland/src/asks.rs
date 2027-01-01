//! What apps ask of the desktop beyond their windows: that one belongs
//! over another, that one comes to the front, that the screen stays on.
//!
//! A dialog says which window it is of (`xdg_toplevel.set_parent`, X11's
//! `WM_TRANSIENT_FOR`; `xdg_foreign`, where that is another app's: a file
//! chooser is), and whether that waits for it (`xdg_dialog`,
//! `_NET_WM_STATE_MODAL`). The window manager is told in the dialog's title
//! (`over_title`), and keeps it over its parent.
//!
//! An app comes to the front only where it was asked to by the person: it
//! has the keyboard, or was given leave by an app that has
//! (`xdg_activation`), or some app was opened a moment ago, which may be
//! one running already that shows its window again. Nothing else takes the
//! keyboard from what is being typed in.

use std::time::{Duration, Instant};

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::compositor::with_states;
use smithay::wayland::idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState};
use smithay::wayland::shell::xdg::dialog::{XdgDialogHandler, XdgDialogState};
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgToplevelSurfaceData};
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use smithay::xwayland::xwm::WmWindowType;
use smithay::xwayland::X11Surface;
use smithay::{delegate_idle_inhibit, delegate_xdg_activation, delegate_xdg_dialog};

use crate::foreign::Foreign;
use crate::awake::{Keep, What};
use crate::state::{Shell, State};

/// How long after an app is opened one may come to the front by itself:
/// time to start, and to find that it runs already.
const OPENING: Duration = Duration::from_secs(15);

/// How long leave to come to the front lasts.
const LEAVE: Duration = Duration::from_secs(30);

/// How often the computer is asked to stay awake while it is to, and for
/// how many seconds: a little longer, and it sleeps again soon after.
const AWAKE_EVERY: Duration = Duration::from_secs(30);
const AWAKE_FOR: i64 = 60;

pub struct Asks {
    activation: XdgActivationState,
    pub(crate) foreign: Foreign,
    _dialogs: XdgDialogState,
    _idle: IdleInhibitManagerState,
    /// The surfaces that keep the screen on while they are there.
    awake: Vec<WlSurface>,
    /// When the window manager was last asked to keep something on, and
    /// for whom.
    asked: Option<(Instant, Keep)>,
    /// When an app was last opened.
    opened: Option<Instant>,
    /// The portal's dialogs for apps that name no window of theirs, and the
    /// window each came over (`portal_opening`).
    nameless: Vec<(ToplevelSurface, Shell)>,
}

/// What GTK's portal calls its dialogs' app.
const PORTAL: &str = "xdg-desktop-portal-gtk";

impl Asks {
    pub fn new(dh: &DisplayHandle) -> Asks {
        Asks {
            activation: XdgActivationState::new::<State>(dh),
            foreign: Foreign::new(dh),
            _dialogs: XdgDialogState::new::<State>(dh),
            _idle: IdleInhibitManagerState::new::<State>(dh),
            awake: Vec::new(),
            asked: None,
            opened: None,
            nameless: Vec::new(),
        }
    }

    pub fn opening(&mut self) {
        self.opened = Some(Instant::now());
    }
}

/// The title of a window over window `parent`, which waits for it
/// (`modal`) or not. No other window's begins with a tab.
fn over_title(parent: i64, modal: bool, title: &str) -> String {
    format!("\tover\t{parent}\t{}\t{title}", if modal { "modal" } else { "" })
}

/// The title of a window of the app `entry`, called `name`: with it, the
/// window manager takes the window in as that app's, before `setApp` can
/// have come.
fn app_title((entry, name): &(String, String), title: &str) -> String {
    format!("\tapp\t{entry}\t{name}\t{title}")
}

impl State {
    /// The window that the app of `shell` says it is over, and whether that
    /// waits for it.
    pub(crate) fn parent_of(&self, shell: &Shell, pid: Option<i32>) -> Option<(usize, bool)> {
        match shell {
            Shell::Xdg(toplevel) => {
                let at = match toplevel.parent() {
                    Some(parent) => self.window_of(&parent)?,
                    None => {
                        let (_, over) = self.asks.nameless.iter().find(|(dialog, _)| dialog == toplevel)?;
                        self.windows.iter().position(|w| w.toplevel == *over)?
                    }
                };
                let modal = with_states(toplevel.wl_surface(), |states| {
                    let data = states.data_map.get::<XdgToplevelSurfaceData>();
                    data.is_some_and(|d| d.lock().unwrap().modal)
                });
                Some((at, modal))
            }
            Shell::X11(window) => {
                let modal = crate::x11::first(window).modal;
                let of = window.is_transient_for();
                let named = of.and_then(|parent| {
                    let x11 = |x: &X11Surface| x.window_id() == parent;
                    self.windows.iter().position(|w| match &w.toplevel {
                        Shell::X11(shown) => x11(shown) || w.x11_popups.iter().any(x11),
                        Shell::Xdg(_) => false,
                    })
                });
                // Of its whole app, or of a window that is not shown.
                let any = || {
                    let dialog = modal || window.window_type() == Some(WmWindowType::Dialog);
                    let same = |w: &crate::state::Window| w.pid == pid && w.toplevel != *shell;
                    let wanted = pid.is_some() && dialog && (modal || of.is_some());
                    let focused = self.windows.iter().position(|w| w.focused && same(w));
                    wanted.then(|| focused.or_else(|| self.windows.iter().rposition(same))).flatten()
                };
                Some((named.or_else(any)?, modal))
            }
        }
    }

    /// Whether the window that `shell` is over is shown.
    pub(crate) fn is_over(&self, shell: &Shell, pid: Option<i32>) -> bool {
        self.parent_of(shell, pid).is_some()
    }

    /// `title` of a window of `shell`, with what it is over where the window
    /// manager keeps it there.
    pub(crate) fn title_told(&mut self, shell: &Shell, pid: Option<i32>, title: &str) -> String {
        let Some((parent, modal)) = self.parent_of(shell, pid) else {
            return title.to_string();
        };
        let key = self.windows[parent].key;
        match self.display.id(key).filter(|_| self.windows[parent].toplevel != *shell) {
            Some(id) if self.display.places(key) => over_title(id, modal, title),
            _ => title.to_string(),
        }
    }

    /// A portal's dialog about to be opened for an app on X11, whose window
    /// a Wayland program has no name for (Dolphin emulator's Open): over the
    /// window in use, which is where it was asked for.
    fn portal_opening(&mut self, shell: &Shell) {
        let Shell::Xdg(dialog) = shell else {
            return;
        };
        self.asks.nameless.retain(|(shown, _)| shown.alive());
        if self.asks.nameless.iter().any(|(shown, _)| shown == dialog) || shell.names() != [PORTAL] {
            return;
        }
        if let Some(used) = self.windows.iter().find(|w| w.focused) {
            self.asks.nameless.push((dialog.clone(), used.toplevel.clone()));
        }
    }

    /// The same for a window about to be opened, with the app it is of where
    /// that is not the one it is over.
    pub(crate) fn title_opening(&mut self, shell: &Shell, pid: Option<i32>, title: &str) -> String {
        self.portal_opening(shell);
        let told = self.title_told(shell, pid, title);
        match self.app_of(shell, pid, &shell.names()).filter(|_| told == title) {
            Some(app) => app_title(&app, title),
            None => told,
        }
    }

    /// Window `at`'s title said, and what it is over with it.
    pub(crate) fn say_title(&mut self, at: usize) {
        let window = &self.windows[at];
        let (key, pid, shell, title) = (window.key, window.pid, window.toplevel.clone(), window.title.clone());
        let title = self.title_told(&shell, pid, &title);
        self.display.set_title(key, &title);
    }

    /// Window `at` is another of the display server's now: those over it
    /// are told.
    pub(crate) fn say_children(&mut self, at: usize) {
        for child in 0..self.windows.len() {
            let window = &self.windows[child];
            let over = self.parent_of(&window.toplevel, window.pid);
            if child != at && over.is_some_and(|(parent, _)| parent == at) {
                self.say_title(child);
            }
        }
    }

    /// Which app a window of `shell` is of: the app of the window it is over
    /// (LibreOffice's dialogs go by a name no app has, and the portal shows
    /// a file chooser for any app); the one that goes by one of `names`,
    /// best first; the Flathub app it runs in; the app its program was opened as (Java's go by a name of its own);
    /// else one by that name.
    fn app_of(&self, shell: &Shell, pid: Option<i32>, names: &[String]) -> Option<(String, String)> {
        if let Some(app) = self.parent_of(shell, pid).and_then(|(parent, _)| self.windows[parent].app.clone()) {
            return Some(app);
        }
        let flatpak = || pid.and_then(crate::apps::flatpak_of).and_then(|id| crate::apps::of_window(&id));
        let known = names.iter().find_map(|name| crate::apps::of_window(name)).or_else(flatpak);
        known
            .map(|app| (app.id, app.name))
            .or_else(|| pid.and_then(crate::apps::opened_as).map(|app| (app.id, app.name)))
            .or_else(|| names.iter().find(|name| !name.is_empty()).map(|n| (n.clone(), crate::apps::name_from(n))))
    }

    /// Which app window `at` is said to the window manager.
    pub(crate) fn say_app(&mut self, at: usize, names: &[String]) {
        let window = &self.windows[at];
        let app = self.app_of(&window.toplevel, window.pid, names);
        if let Some(app) = app.filter(|app| window.app.as_ref() != Some(app)) {
            self.display.set_app(window.key, &app.0, &app.1);
            // Heard of as a title is, where `setApp` alone changes nothing
            // on the screen.
            self.display.set_title(window.key, &app_title(&app, &window.title));
            self.windows[at].app = Some(app);
        }
    }

    pub(crate) fn xdg_parented(&mut self, toplevel: ToplevelSurface) {
        self.parented(Shell::Xdg(toplevel));
    }

    pub(crate) fn x11_parented(&mut self, window: &X11Surface) {
        self.parented(Shell::X11(window.clone()));
    }

    /// A window open already is over another now, whose app it is of, or
    /// over none.
    fn parented(&mut self, shell: Shell) {
        if let Some(at) = self.windows.iter().position(|w| w.toplevel == shell) {
            self.say_app(at, &shell.names());
            self.say_title(at);
        }
    }

    /// Whether window `at` may come to the front by itself: its app has the
    /// keyboard in another.
    fn may_come(&self, at: usize) -> bool {
        let of = |w: &crate::state::Window| match &w.toplevel {
            Shell::Xdg(toplevel) => toplevel.wl_surface().client().map(|c| c.id()),
            Shell::X11(_) => None,
        };
        let asks = &self.windows[at];
        let same = |w: &crate::state::Window| of(w) == of(asks) && (of(w).is_some() || w.pid == asks.pid);
        self.windows.iter().any(|w| w.focused && same(w))
            || self.asks.opened.is_some_and(|when| when.elapsed() < OPENING)
    }

    /// Window `at` asks to be brought to the front, with `leave` or without.
    pub(crate) fn come(&mut self, at: usize, leave: bool) {
        let window = &self.windows[at];
        if !window.focused && (leave || self.may_come(at)) {
            self.display.activate(window.key);
        }
    }

    /// The app `entry` was opened again, or a notification of it clicked:
    /// its newest window comes to the front, and one it shows itself for it
    /// may too.
    pub fn raise(&mut self, entry: &str) {
        self.asks.opening();
        let its = |w: &&crate::state::Window| w.app.as_ref().is_some_and(|(id, _)| id == entry);
        if let Some(key) = self.windows.iter().rev().find(its).map(|w| w.key) {
            self.display.activate(key);
        }
    }

    /// The computer kept awake, while a film plays.
    pub fn awake_due(&mut self) {
        let shown = self.asks.awake.iter().filter(|surface| surface.is_alive()).find_map(|s| self.window_of(s));
        let shown = shown.map(|at| {
            let app = self.windows[at].app.as_ref().map(|(_, name)| name.clone());
            Keep { what: What::Display, who: app.unwrap_or_else(|| "a Linux app".into()) }
        });
        let keep = shown.or_else(crate::awake::wanted);
        if let Some((when, before)) = &self.asks.asked {
            if keep.as_ref() == Some(before) && when.elapsed() < AWAKE_EVERY {
                return;
            }
            if keep.as_ref() != Some(before) {
                let before = before.clone();
                self.display.keep_awake(&before, 0);
            }
        }
        if let Some(keep) = &keep {
            self.display.keep_awake(keep, AWAKE_FOR);
        }
        self.asks.asked = keep.map(|keep| (Instant::now(), keep));
    }

    /// How long until it is to be asked again.
    pub fn awake_wait(&self) -> Option<Duration> {
        self.asks.asked.as_ref().map(|(when, _)| AWAKE_EVERY.saturating_sub(when.elapsed()))
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.asks.activation
    }

    /// Leave is for an app that has the keyboard to give.
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        self.asks.activation.retain_tokens(|_, data| data.timestamp.elapsed() < LEAVE);
        let focus = self.keyboard.current_focus().and_then(|s| s.client()).map(|c| c.id());
        // One without is told a token all the same, which is worth nothing:
        // the app may still come where it could without (`may_come`).
        data.user_data.insert_if_missing(|| data.serial.is_some() && focus.is_some() && focus == data.client_id);
        true
    }

    fn request_activation(&mut self, token: XdgActivationToken, data: XdgActivationTokenData, surface: WlSurface) {
        self.asks.activation.remove_token(&token);
        let leave = data.user_data.get::<bool>() == Some(&true) && data.timestamp.elapsed() < LEAVE;
        if let Some(at) = self.window_of(&surface) {
            self.come(at, leave);
        }
    }
}

impl XdgDialogHandler for State {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, _modal: bool) {
        self.xdg_parented(toplevel);
    }
}

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        self.asks.awake.retain(|s| s.is_alive());
        self.asks.awake.push(surface);
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        if let Some(i) = self.asks.awake.iter().position(|s| *s == surface) {
            self.asks.awake.remove(i);
        }
    }
}

delegate_xdg_activation!(State);
delegate_xdg_dialog!(State);
delegate_idle_inhibit!(State);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dialog_says_what_it_is_over() {
        assert_eq!(over_title(7, true, "Open"), "\tover\t7\tmodal\tOpen");
        assert_eq!(over_title(7, false, ""), "\tover\t7\t\t");
    }
}

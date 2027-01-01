//! The Wayland side: what Smithay is told and asked, and each window's
//! life, from an app's first commit to its window closing.
//!
//! A window is a toplevel (`xdg_toplevel`), or an X11 window shown
//! through Xwayland (`x11.rs`), and the display server's window shown for
//! it. What the app commits is kept as pixels
//! (`compose`); the window is drawn again, with its popups, once a turn
//! of the main loop when anything in it changed. Input comes from the
//! display server, for the window as a whole, and goes to the surface
//! under the pointer, or with the keyboard.
//!
//! Apps are told they are tiled (no shadows, square corners, the window
//! manager's title bar and not one of their own where they listen:
//! `xdg-decoration`), as each window's place and size are the window
//! manager's to choose.

use std::os::fd::OwnedFd;
use std::time::Instant;

use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::delegate_compositor;
use smithay::delegate_data_device;
use smithay::delegate_output;
use smithay::delegate_shm;
use smithay::delegate_xdg_decoration;
use smithay::delegate_xdg_shell;
use smithay::delegate_viewporter;
use smithay::delegate_dmabuf;
use smithay::delegate_pointer_gestures;
use smithay::delegate_cursor_shape;
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::tablet_manager::TabletSeatHandler;
use smithay::wayland::pointer_gestures::PointerGesturesState;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::{Buffer, Format, Fourcc, Modifier};
use smithay::wayland::dmabuf::{
    get_dmabuf, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use smithay::wayland::viewporter::{ensure_viewport_valid, ViewporterState};
use smithay::input::keyboard::{FilterResult, KeyboardHandle, XkbConfig};
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent, PointerHandle,
};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::wl_seat::WlSeat;
use smithay::reexports::wayland_server::protocol::wl_shm;
use smithay::reexports::wayland_server::protocol::wl_data_device_manager::DndAction;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource};
use smithay::utils::{Logical, Point, Rectangle, Serial, SERIAL_COUNTER};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    get_parent, with_states, with_surface_tree_downward, BufferAssignment, CompositorClientState, Damage,
    CompositorHandler, CompositorState, SurfaceAttributes, TraversalAction,
};
use smithay::wayland::output::{OutputHandler, OutputManagerState};
use smithay::wayland::selection::data_device::{
    set_data_device_focus,
    DataDeviceHandler, DataDeviceState,
};
use smithay::wayland::selection::primary_selection::set_primary_focus;
use smithay::wayland::selection::{SelectionHandler, SelectionSource, SelectionTarget};
use smithay::wayland::shell::xdg::decoration::{XdgDecorationHandler, XdgDecorationState};
use smithay::delegate_kde_decoration;
use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration::{
    Mode as KdeSurfaceMode, OrgKdeKwinServerDecoration,
};
use smithay::reexports::wayland_protocols_misc::server_decoration::server::org_kde_kwin_server_decoration_manager::Mode as KdeMode;
use smithay::reexports::wayland_server::WEnum;
use smithay::wayland::shell::kde::decoration::{KdeDecorationHandler, KdeDecorationState};
use smithay::wayland::shell::xdg::{SurfaceCachedState, 
    PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    XdgToplevelSurfaceData,
};
use smithay::wayland::shm::{with_buffer_contents, ShmHandler, ShmState};
use smithay::wayland::xwayland_shell::XWaylandShellState;
use smithay::xwayland::{X11Surface, XWaylandClientData};

use crate::compose::{self, Area, Picture, Pixels, SurfacePixels};
use crate::clipboard;
use crate::keys;
use crate::popups::Placed;
use crate::saule::{self, Said};

/// How big a window is made before the window manager has said: an app
/// draws at it until then.
const FIRST_SIZE: (i32, i32) = (800, 560);

/// How large a window that asks for no window manager is at least, to be
/// one that is meant to be seen by itself: apps have small ones to talk by.
const ALONE: i32 = 64;

/// The screen apps are told of until the window manager says its size.
const SCREEN: (i32, i32) = (1920, 1080);

pub struct Window {
    pub key: u64,
    pub toplevel: Shell,
    /// Open popups, the lowest first.
    pub popups: Vec<PopupSurface>,
    /// An X11 app's menus, lists and tooltips over it, the lowest first.
    pub(crate) x11_popups: Vec<X11Surface>,
    /// Those shown in windows of their own (`popups.rs`).
    pub(crate) over: Vec<crate::popups::Over>,
    /// The room they have on the screen, in points from its corner, as last
    /// said; None where they are drawn in it.
    pub(crate) room: Option<Rectangle<i32, Logical>>,
    /// Popups that asked for the keyboard (menus): which of them.
    pub grabbing: Vec<WlSurface>,
    pub dirty: bool,
    pub focused: bool,
    /// Keys held down in it, as Linux numbers them.
    pub held: Vec<u32>,
    /// The Super key is down: what the window manager sends with it is
    /// a Mac's Command shortcut, which a Linux app mostly has on Ctrl
    /// (`keys::command_as`). Super itself is not passed on.
    pub(crate) command: bool,
    /// The keys pressed as such, the key each was sent as, and the
    /// modifiers it was sent with, let go with it.
    pub(crate) commanded: Vec<(u32, u32, Vec<u32>)>,
    /// Option (`keys::is_option`) held, and let go of for the app: what was
    /// pressed with it is Ctrl's (`keys::word_as`). Pressed again for the
    /// next key that is not.
    pub(crate) lifted: Vec<u32>,
    /// A terminal's app (`is_terminal`): its copy and paste take Shift
    /// as well, Ctrl+C being the shell's.
    pub(crate) terminal: bool,
    /// Where each popup's surface was drawn, and the box it covers.
    placed_popups: Vec<Placed>,
    pub(crate) title: String,
    /// The app it was said to be: its desktop entry and its name.
    pub(crate) app: Option<(String, String)>,
    /// What was shown last, kept to draw only what changes on it.
    pub(crate) picture: Picture,
    /// The size in pixels the window manager last gave it.
    pub(crate) told: Option<(i32, i32)>,
    /// The app's GPU buffers the display server has been given for this
    /// window (`gpu.rs`), oldest first, and whether its frames come from
    /// them now.
    shared: Vec<(WlBuffer, Dmabuf)>,
    shared_on: bool,
    /// The display server would not take them: drawn here from now on.
    gpu_failed: bool,
    /// The app's process, where the connection says (`ending`).
    pub(crate) pid: Option<i32>,
    /// Since when its first commit has waited for the window manager to
    /// say its size: told in its first configure, so that the app draws
    /// its first frame at the size it is shown at, not one of its own
    /// that the window is then resized from (`configure_due`).
    waiting: Option<std::time::Instant>,
    /// The size the window manager last said, and since when: an app
    /// that drew its first frame at a size of its own and let the one it
    /// was told go by (RetroArch) is told once more (`configure_due`).
    wanted: Option<((i32, i32), std::time::Instant)>,
    /// Since when its app fixes another size than it draws (`xdg_refixed`).
    refixing: Option<std::time::Instant>,
    /// Whose frame the window has, as the window manager was last told, and
    /// how that is made out where its app draws its own (`frames.rs`).
    pub(crate) own_frame: Option<crate::frame::Frame>,
    pub(crate) reading: Option<crate::frame::Reading>,
    /// An X11 app's window, opened as large as the screen: a game's.
    pub(crate) covering: bool,
    /// Its app asked for it to be maximised, and has not asked it back.
    zoomed: bool,
    /// When it was last pressed, and how far from its top, in pixels.
    pub(crate) pressed: Option<(Instant, f64)>,
    /// The size its app fixed (`x11::fixed`), a Wayland app's in points and
    /// an X11 one's in pixels: the size it is shown at, where the window
    /// manager gives it as good as that.
    pub(crate) fixed: Option<(i32, i32)>,
    /// The least its app may be shown at, in points, as the window manager
    /// was last told it (`frames::tell_least`).
    pub(crate) least: (i32, i32),
}

impl Window {
    fn new(key: u64, toplevel: Shell, pid: Option<i32>) -> Window {
        Window {
            pid,
            key,
            toplevel,
            popups: Vec::new(),
            x11_popups: Vec::new(),
            over: Vec::new(),
            room: None,
            grabbing: Vec::new(),
            dirty: false,
            focused: false,
            held: Vec::new(),
            command: false,
            commanded: Vec::new(),
            lifted: Vec::new(),
            terminal: false,
            placed_popups: Vec::new(),
            picture: Picture::default(),
            told: None,
            shared: Vec::new(),
            shared_on: false,
            gpu_failed: false,
            title: String::new(),
            app: None,
            waiting: None,
            wanted: None,
            refixing: None,
            own_frame: None,
            reading: None,
            covering: false,
            zoomed: false,
            pressed: None,
            fixed: None,
            least: (0, 0),
        }
    }
}

/// What an app said of its window's frame (`xdg-decoration`, or KDE's
/// protocol, on its surface): `true` when it draws its own.
#[derive(Default)]
struct FrameSaid(std::sync::Mutex<Option<bool>>);

fn frame_said(surface: &WlSurface, own: bool) {
    with_states(surface, |states| {
        states.data_map.insert_if_missing_threadsafe(FrameSaid::default);
        if let Some(said) = states.data_map.get::<FrameSaid>() {
            *said.0.lock().unwrap() = Some(own);
        }
    });
}

/// What the app of `surface` said of its frame, if anything: `true`, that
/// it draws it.
pub(crate) fn frame_asked(surface: &WlSurface) -> Option<bool> {
    with_states(surface, |states| states.data_map.get::<FrameSaid>().and_then(|said| *said.0.lock().unwrap()))
}

/// Whether an app draws its window's whole frame, its own buttons among
/// it, so the window manager draws none: a Wayland app that asked to
/// (`said` true), or said nothing of it, speaking neither protocol (GTK
/// with a header bar, GNOME's apps); an X11 app that asked for no frame
/// (`_MOTIF_WM_HINTS`, an Electron app's own). Any other has the window
/// manager's title bar.
pub(crate) fn draws_own_frame(x11: bool, said: Option<bool>, x11_frameless: bool) -> bool {
    if x11 {
        return x11_frameless;
    }
    said.unwrap_or(true)
}

/// A Wayland app's window before its first commit: only then has it said
/// what the window is, its size and whether that is fixed among it, and it
/// is opened as that (`State::xdg_opened`). A dialog that fixes no size is
/// opened at the one it draws itself at, told none: how much it holds only
/// its app knows, and it stands over a window, not beside others.
struct Coming {
    surface: ToplevelSurface,
    /// Told to choose its size.
    choosing: bool,
    fullscreen: bool,
    asked: Vec<Asked>,
}

fn title_of(surface: &ToplevelSurface) -> String {
    with_states(surface.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>();
        data.and_then(|d| d.lock().unwrap().title.as_deref().map(plain)).unwrap_or_default()
    })
}

fn app_id(surface: &ToplevelSurface) -> String {
    with_states(surface.wl_surface(), |states| {
        let data = states.data_map.get::<XdgToplevelSurfaceData>();
        data.and_then(|d| d.lock().unwrap().app_id.clone()).unwrap_or_default()
    })
}

/// `title` as the window manager is told it: one that begins with a tab
/// says something else of its window there (`popups.rs`).
fn plain(title: &str) -> String {
    title.trim_start_matches('\t').to_string()
}

/// The size in points a Wayland app fixed for its window (a dialog's): the
/// least and the most it may be, where they are one.
fn fixed_size(surface: &WlSurface) -> Option<(i32, i32)> {
    let (least, most) = with_states(surface, |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let said = cached.current();
        (said.min_size, said.max_size)
    });
    crate::x11::fixed(Some(least), Some(most)).then_some((least.w, least.h))
}

/// The surface of `root`'s, placed at `at`, that takes the pointer at
/// `point`, and where it is.
fn taking(root: &WlSurface, at: Point<i32, Logical>, point: Point<f64, Logical>) -> Option<(WlSurface, Point<i32, Logical>)> {
    compose::placed(root, at).into_iter().rev().find(|(surface, at)| compose::takes(surface, *at, point))
}

/// What an app asks of its window with its own buttons (`State::asked`).
pub(crate) enum Asked {
    Minimise,
    Zoom,
    Unzoom,
    Move,
}

/// What a window is to its app.
#[derive(Clone, PartialEq)]
pub enum Shell {
    /// A Wayland app's `xdg_toplevel`.
    Xdg(ToplevelSurface),
    /// An X11 app's window, through Xwayland (`x11.rs`).
    X11(X11Surface),
}

impl Shell {
    /// The surface it is drawn on: an X11 window's once Xwayland has
    /// said which it is.
    pub fn wl_surface(&self) -> Option<WlSurface> {
        match self {
            Shell::Xdg(toplevel) => Some(toplevel.wl_surface().clone()),
            Shell::X11(window) => window.wl_surface(),
        }
    }

    /// What its app calls itself in it, best first.
    pub(crate) fn names(&self) -> Vec<String> {
        match self {
            Shell::Xdg(toplevel) => vec![app_id(toplevel)],
            Shell::X11(window) => vec![window.class(), window.instance()],
        }
    }

    pub(crate) fn close(&self) {
        match self {
            Shell::Xdg(toplevel) => toplevel.send_close(),
            Shell::X11(window) => {
                let _ = window.close();
            }
        }
    }
}

/// How long an app may go on drawing another size than the one it fixes
/// now, before its window is shown at that one all the same.
const REFIXED: std::time::Duration = std::time::Duration::from_secs(1);

/// How long an app has to take the size it was told before it is told
/// again.
const SIZE_AGAIN: std::time::Duration = std::time::Duration::from_millis(400);

/// How long a new window's first configure waits for its size.
const SIZE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

pub struct State {
    pub dh: DisplayHandle,
    pub compositor: CompositorState,
    /// Pictures the chip is still drawing (`unfinished.rs`).
    pub unfinished: crate::unfinished::Unfinished,
    pub xdg: XdgShellState,
    pub shm: ShmState,
    pub seat_state: SeatState<State>,
    pub seat: Seat<State>,
    pub keyboard: KeyboardHandle<State>,
    pub pointer: PointerHandle<State>,
    pub data_device: DataDeviceState,
    // Held for the globals they serve, and never asked anything here.
    #[allow(dead_code)]
    pub outputs: OutputManagerState,
    #[allow(dead_code)]
    pub decorations: XdgDecorationState,
    /// KDE's older protocol for the same, which GTK speaks: a GTK app
    /// with a plain title bar leaves it to the window manager, one with
    /// its own (a header bar) says so.
    pub kde_decorations: KdeDecorationState,
    /// Held while the bridge runs: no handler of ours reads it.
    #[allow(dead_code)]
    pub viewporter: ViewporterState,
    /// Apps' GPU buffers (`linux-dmabuf`), offered where this computer's
    /// chip is one they draw on (`gpu.rs`).
    pub dmabuf: DmabufState,
    #[allow(dead_code)]
    dmabuf_global: Option<DmabufGlobal>,
    gpu_on: bool,
    #[allow(dead_code)]
    pub output: Output,
    /// The screen's own size, as the window manager last said (`fit_screen`).
    pub(crate) screen: (i32, i32),
    /// How many of its pixels a point is (`scale.rs`).
    pub(crate) scale: f64,
    _scales: crate::scale::Scales,
    pub display: saule::Display,
    pub windows: Vec<Window>,
    coming: Vec<Coming>,
    /// X11 apps' windows (`x11.rs`).
    pub x11: crate::x11::X11,
    pub(crate) server: crate::x11_server::Server,
    pub(crate) status: crate::status::Status,
    pub(crate) drag: crate::drag::Drag,
    pub xwayland_shell: XWaylandShellState,
    pub(crate) start: Instant,
    /// The clipboard (`clipboard.rs`).
    pub(crate) copies: clipboard::Copies,
    pub(crate) asks: crate::asks::Asks,
    pub(crate) typing: crate::typing::Typing,
    pub(crate) touch: crate::touch::Touch,
    pub(crate) copying: clipboard::Ways,
    /// The window the pointer is over, for its cursor.
    pub(crate) under: Option<u64>,
    /// The buttons that are down, Linux's numbers, each with the display
    /// server's window it was pressed in.
    pub(crate) buttons: Vec<(u64, u32)>,
    /// The display server's window it was last said to be in, a menu's too.
    pub(crate) pointed: Option<u64>,
    pub(crate) cursors: crate::cursors::Cursors,
    /// The pointer held in place for a game (`hold.rs`).
    pub(crate) hold: crate::hold::Hold,
    /// Pinches as touchpads give them (`pointer-gestures`), which browsers
    /// zoom by. Held for its global.
    #[allow(dead_code)]
    gestures: PointerGesturesState,
    // Lets an app name its pointer (`wp_cursor_shape_v1`), drawn from
    // Saule's own set, as GTK 4, Qt 6, Firefox and Chromium ask for it.
    _cursor_shapes: CursorShapeManagerState,
    /// A pinch going on: its scale since it began, and when the last of
    /// it came. The window manager says no end: one is made once none has
    /// come for `PINCH_OVER`.
    pinch: Option<(f64, Instant)>,
    /// What of a wheel's turn no app was told of yet, across and down
    /// (`whole_steps`).
    scrolled: [f64; 2],
    /// Where the pointer was last said to be: on which surface, which is
    /// where, and the place itself.
    moved_to: Option<(Option<(WlSurface, Point<f64, Logical>)>, (f64, f64))>,
    /// Apps that have had a window, ended once they have none
    /// (`ending`).
    /// The apps being quit (`quitting.rs`).
    pub(crate) quits: Vec<crate::quitting::Quit>,
    pub ending: crate::ending::Ending,
    /// The look apps are given, and followed (`look.rs`).
    pub(crate) looks: crate::look::Looks,
    /// The frame each app's last window had, by what the app calls itself.
    pub(crate) frames: std::collections::HashMap<String, crate::frame::Frame>,
}

/// How long after the last of a pinch it is over.
const PINCH_OVER: std::time::Duration = std::time::Duration::from_millis(150);

fn screen_mode(size: (i32, i32)) -> smithay::output::Mode {
    smithay::output::Mode { size: size.into(), refresh: 60_000 }
}

/// The size of the screen X11 apps are told of: the real one's, larger
/// where a window is.
fn screen_for(screen: (i32, i32), windows: impl Iterator<Item = (i32, i32)>) -> (i32, i32) {
    windows.fold(screen, |(w, h), (ww, wh)| (w.max(ww), h.max(wh)))
}

impl State {
    /// `gpu`: the render device apps are to draw on, where they draw on
    /// the chip (`gpu::decide`); None where they draw on the processor.
    pub fn new(dh: &DisplayHandle, mut display: saule::Display, layout: &str, gpu: Option<libc::dev_t>) -> State {
        // The sixth version tells each surface its scale.
        let compositor = CompositorState::new_v6::<State>(dh);
        let xdg = XdgShellState::new::<State>(dh);
        let shm = ShmState::new::<State>(dh, vec![]);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "seat0");
        let xkb = XkbConfig {
            layout,
            ..XkbConfig::default()
        };
        let keyboard = seat
            .add_keyboard(xkb, 500, 30)
            .or_else(|_| seat.add_keyboard(XkbConfig::default(), 500, 30))
            .expect("a keyboard, with the US layout at least");
        // Num Lock on, as the display server has it from the start: the
        // keypad types digits in a Linux app as it does elsewhere.
        let mut locks = keyboard.modifier_state();
        locks.num_lock = true;
        keyboard.set_modifier_state(locks);
        let pointer = seat.add_pointer();
        let data_device = DataDeviceState::new::<State>(dh);
        let outputs = OutputManagerState::new_with_xdg_output::<State>(dh);
        let decorations = XdgDecorationState::new::<State>(dh);
        let kde_decorations = KdeDecorationState::new::<State>(dh, KdeMode::Server);
        // Surfaces cropped and scaled (`compose.rs`): what a video player
        // (mpv) will not open a window without.
        let viewporter = ViewporterState::new::<State>(dh);
        // In the plain layout only (`LINEAR`), which the processor can
        // read where a window is drawn here.
        let mut dmabuf = DmabufState::new();
        let dmabuf_global = gpu.and_then(|device| {
            let formats = [Fourcc::Argb8888, Fourcc::Xrgb8888].map(|code| Format { code, modifier: Modifier::Linear });
            let feedback = DmabufFeedbackBuilder::new(device, formats).build().ok()?;
            Some(dmabuf.create_global_with_default_feedback::<State>(dh, &feedback))
        });
        let gpu_on = dmabuf_global.is_some();
        let output = Output::new(
            "SAULE-1".into(),
            smithay::output::PhysicalProperties {
                size: (0, 0).into(),
                subpixel: smithay::output::Subpixel::Unknown,
                make: "Saule".into(),
                model: "Display".into(),
            },
        );
        let _ = output.create_global::<State>(dh);
        let (screen, scale) = display.screen().unwrap_or((SCREEN, 1.0));
        let mode = screen_mode(screen);
        output.change_current_state(Some(mode), None, Some(crate::scale::output(scale)), Some((0, 0).into()));
        output.set_preferred(mode);
        State {
            dh: dh.clone(),
            compositor,
            unfinished: Default::default(),
            xdg,
            shm,
            seat_state,
            seat,
            keyboard,
            pointer,
            data_device,
            outputs,
            decorations,
            kde_decorations,
            viewporter,
            dmabuf,
            dmabuf_global,
            gpu_on,
            output,
            screen,
            scale,
            _scales: crate::scale::Scales::new(dh),
            display,
            windows: Vec::new(),
            coming: Vec::new(),
            x11: crate::x11::X11::default(),
            server: crate::x11_server::Server::default(),
            status: crate::status::Status::default(),
            drag: crate::drag::Drag::default(),
            xwayland_shell: XWaylandShellState::new::<State>(dh),
            start: Instant::now(),
            copies: clipboard::Copies::default(),
            asks: crate::asks::Asks::new(dh),
            typing: crate::typing::Typing::new(dh),
            touch: crate::touch::Touch::default(),
            copying: clipboard::Ways::new(dh),
            under: None,
            buttons: Vec::new(),
            pointed: None,
            cursors: crate::cursors::Cursors::default(),
            hold: crate::hold::Hold::new(dh),
            gestures: PointerGesturesState::new::<State>(dh),
            _cursor_shapes: CursorShapeManagerState::new::<State>(dh),
            pinch: None,
            scrolled: [0.0; 2],
            moved_to: None,
            ending: crate::ending::Ending::default(),
            quits: Vec::new(),
            looks: crate::look::Looks::new(),
            frames: std::collections::HashMap::new(),
        }
    }

    /// Apps left without a window ended (`ending`): every second or so.
    fn showing(&self) -> Vec<i32> {
        self.windows.iter().filter_map(|w| w.pid).collect()
    }

    pub fn end_windowless(&mut self) {
        let showing = self.showing();
        let quits = self.quit_pids();
        self.ending.check(&showing, &self.status.pids(), &quits);
    }

    /// How long the main loop may wait, in milliseconds: not past the end of
    /// a pinch, nor anything else that is only a time to come. For as long as
    /// it takes (-1) with nothing of the kind: no app here moves, and nothing
    /// wakes the processor (#97).
    pub fn wait_ms(&self) -> i32 {
        let sizing = self.windows.iter().any(|w| w.waiting.is_some() || w.wanted.is_some() || w.refixing.is_some());
        if self.pinch.is_some() || sizing || self.drag.waits() {
            50
        } else {
            // Nor past a frame to be made out, or a look to be taken in.
            let of = |wait: std::time::Duration| wait.as_millis().min(i32::MAX as u128 - 1) as i32 + 1;
            let ending = self.ending.waits(&self.showing()).then_some(1000);
            let quits = (!self.quits.is_empty()).then_some(250);
            let waits = [
                self.frames_wait().map(of),
                self.looks.wait_ms(),
                self.awake_wait().map(of),
                self.server.idle_wait().map(of),
                ending,
                quits,
            ];
            waits.into_iter().flatten().min().unwrap_or(-1)
        }
    }

    /// New windows whose size the window manager hasn't said in time:
    /// configured without one, the app choosing.
    pub fn configure_due(&mut self) {
        let refixed = |w: &Window| w.refixing.is_some_and(|since| since.elapsed() >= REFIXED);
        let roots: Vec<_> = self.windows.iter().filter(|w| refixed(w)).filter_map(|w| w.toplevel.wl_surface()).collect();
        for root in roots {
            self.xdg_refixed(&root);
        }
        for window in &mut self.windows {
            // X11 windows are sized as they are shown (`x11_shown`).
            let Shell::Xdg(toplevel) = window.toplevel.clone() else {
                continue;
            };
            if window.waiting.is_some_and(|since| since.elapsed() >= SIZE_WAIT) {
                window.waiting = None;
                if !toplevel.is_initial_configure_sent() {
                    toplevel.send_configure();
                }
            }
            // Drawn at a size other than the one it was told, a moment
            // after: told it again, once.
            if let Some(((w, h), since)) = window.wanted {
                if since.elapsed() >= SIZE_AGAIN && toplevel.is_initial_configure_sent() {
                    window.wanted = None;
                    let g = compose::geometry(toplevel.wl_surface());
                    let drawn = g.size.w > 0 && g.size.h > 0;
                    if drawn && (g.size.w, g.size.h) != (w, h) {
                        eprintln!(
                            "saule-wayland: \"{}\" drew {}x{}, not the {}x{} it was told: told again",
                            window.title, g.size.w, g.size.h, w, h
                        );
                        toplevel.with_pending_state(|state| state.size = Some((w, h).into()));
                        toplevel.send_configure();
                    }
                }
            }
        }
    }

    /// A pinch none of has come for a moment, over.
    pub fn pinch_due(&mut self) {
        if self.pinch.is_some_and(|(_, last)| last.elapsed() >= PINCH_OVER) {
            self.end_pinch();
        }
    }

    fn end_pinch(&mut self) {
        if self.pinch.take().is_none() {
            return;
        }
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.time();
        let pointer = self.pointer.clone();
        pointer.gesture_pinch_end(
            self,
            &smithay::input::pointer::GesturePinchEndEvent { serial, time, cancelled: false },
        );
        pointer.frame(self);
    }

    pub(crate) fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// Window `surface` to fill the screen (`on`) or not: said to the
    /// window manager, and to the app in its toplevel's state.
    pub(crate) fn fullscreen(&mut self, shell: Shell, on: bool) {
        if let Some(coming) = self.coming_as(&shell) {
            coming.fullscreen = on;
            return;
        }
        let Some(at) = self.windows.iter().position(|w| w.toplevel == shell) else {
            return;
        };
        match &shell {
            Shell::Xdg(surface) => {
                surface.with_pending_state(|state| {
                    if on {
                        state.states.set(xdg_toplevel::State::Fullscreen);
                    } else {
                        state.states.unset(xdg_toplevel::State::Fullscreen);
                    }
                });
                let _ = surface.send_configure();
            }
            Shell::X11(window) => {
                let _ = window.set_fullscreen(on);
            }
        }
        let key = self.windows[at].key;
        self.display.set_fullscreen(key, on);
    }

    /// An X11 app asked for a frame, or for none: looked at again as its
    /// window is next drawn.
    pub(crate) fn x11_reframed(&mut self, surface: &WlSurface) {
        self.frame_changed(surface);
    }

    /// An app changed its mind about its frame: looked at again as its
    /// window is next drawn.
    fn frame_changed(&mut self, surface: &WlSurface) {
        if let Some(at) = self.window_of(surface) {
            self.windows[at].dirty = true;
        }
    }

    /// The app's own buttons and title bar, where it draws its frame: its
    /// minimise, its maximise (the window manager's zoom, either way) and a
    /// drag on its title bar, passed to the window manager.
    pub(crate) fn asked(&mut self, shell: &Shell, what: Asked) {
        if let Some(coming) = self.coming_as(shell) {
            coming.asked.push(what);
            return;
        }
        let Some(at) = self.windows.iter().position(|w| &w.toplevel == shell) else {
            return;
        };
        let key = self.windows[at].key;
        match what {
            Asked::Minimise => self.display.minimise(key),
            // Back again only where the app had it so: GTK 4 says of every
            // window it opens that it is not maximised.
            Asked::Unzoom if !std::mem::take(&mut self.windows[at].zoomed) => {}
            Asked::Zoom | Asked::Unzoom if self.bar_double_clicked(at) => self.display.title_action(key),
            Asked::Zoom => {
                self.windows[at].zoomed = true;
                self.display.zoom(key);
            }
            Asked::Unzoom => self.display.zoom(key),
            Asked::Move => {
                self.finger_taken();
                self.display.start_move(key);
            }
        }
    }

    fn coming_as(&mut self, shell: &Shell) -> Option<&mut Coming> {
        self.coming.iter_mut().find(|c| matches!(shell, Shell::Xdg(surface) if surface == &c.surface))
    }

    pub(crate) fn window_of(&self, surface: &WlSurface) -> Option<usize> {
        let mut root = surface.clone();
        while let Some(parent) = get_parent(&root) {
            root = parent;
        }
        self.windows.iter().position(|w| {
            w.toplevel.wl_surface().as_ref() == Some(&root)
                || w.x11_popups.iter().any(|p| p.wl_surface().as_ref() == Some(&root))
                || w.popups.iter().any(|p| {
                    let mut top = p.wl_surface().clone();
                    while let Some(parent) = get_parent(&top) {
                        top = parent;
                    }
                    p.wl_surface() == &root || top == root
                })
        })
    }

    pub(crate) fn by_key(&self, key: u64) -> Option<usize> {
        self.windows.iter().position(|w| w.key == key)
    }

    // ---- What the display server said -----------------------------------

    pub fn said(&mut self, key: u64, said: Said) {
        if self.status_said(key, &said) {
            return;
        }
        // A menu's window: what happens to it happens in the one it is over.
        let (at, from) = match (self.by_key(key), self.over_by_key(key)) {
            (Some(at), _) => (at, None),
            (None, Some((at, from))) => (at, Some((f64::from(from.0), f64::from(from.1)))),
            (None, None) => return,
        };
        let said = match (from, said) {
            (None, said) => said,
            (Some((dx, dy)), Said::Pointer(x, y)) => Said::Pointer(x + dx, y + dy),
            (Some((dx, dy)), Said::Zoom(by, x, y)) => Said::Zoom(by, x + dx, y + dy),
            // Pressed somewhere that is neither a menu nor their window.
            (Some(_), Said::Close) => return self.dismiss_popups(at),
            (Some(_), said @ (Said::Moved(..) | Said::Touch(_) | Said::Leave | Said::Button(..) | Said::Wheel(..))) => said,
            // Its size and scale are its app's, and the keyboard the
            // window's under it.
            (Some(_), _) => return,
        };
        match said {
            Said::Configure(w, h) => {
                if w > 0 && h > 0 {
                    self.windows[at].told = Some((w as i32, h as i32));
                    self.turned_screen((w as i32, h as i32));
                    let toplevel = match self.windows[at].toplevel.clone() {
                        Shell::Xdg(toplevel) => toplevel,
                        Shell::X11(window) => {
                            let size = crate::x11::given((w as i32, h as i32), self.windows[at].fixed);
                            let _ = window.configure(Rectangle::new((0, 0).into(), size.into()));
                            self.fit_screen();
                            return;
                        }
                    };
                    let size = self.points_told((w as i32, h as i32), self.windows[at].fixed);
                    self.windows[at].wanted = Some((size, std::time::Instant::now()));
                    toplevel.with_pending_state(|state| state.size = Some(size.into()));
                    if toplevel.is_initial_configure_sent() {
                        toplevel.send_pending_configure();
                    } else if self.windows[at].waiting.take().is_some() {
                        toplevel.send_configure();
                    }
                }
            }
            Said::Scale(scale) => self.rescale(scale),
            Said::Focus(focused) => self.focus(at, focused),
            Said::Key(name, down) => self.key(at, &name, down),
            Said::Text(text) => self.text(at, &text),
            Said::Pointer(x, y) => {
                self.pointed = Some(key);
                self.x11_pulled_to(at, x, y);
                if !self.dragged_to(at, x, y) && !self.turned_to(at, x, y) {
                    self.motion(at, x, y);
                }
            }
            Said::Moved(by, raw) => self.turned(at, by, raw),
            Said::Touch(touching) => {
                self.hold.touching = touching;
                if touching {
                    self.fingers();
                }
            }
            // It may have come to a menu, or from one, before this was said.
            Said::Leave if self.drag_left_window(at) => {}
            Said::Leave if self.pointed != Some(key) => {}
            Said::Leave => {
                self.pointed = None;
                let serial = SERIAL_COUNTER.next_serial();
                let time = self.time();
                let pointer = self.pointer.clone();
                pointer.motion(self, None, &MotionEvent { location: (-1.0, -1.0).into(), serial, time });
                pointer.frame(self);
                self.under = None;
            }
            Said::Button(button, down) => {
                self.end_pinch();
                self.hold.pressed = down;
                if let Some(code) = keys::button(button) {
                    self.buttons.retain(|(_, b)| *b != code);
                    if down {
                        self.buttons.push((key, code));
                    }
                }
                if button == 1 && !down && (self.x11_pull_ends() || self.drag_let_go()) {
                    return;
                }
                self.button(at, button, down)
            }
            Said::Zoom(by, x, y) => {
                // Over the window, between the fingers; begun, then grown
                // by as much.
                self.motion(at, x, y);
                let time = self.time();
                let pointer = self.pointer.clone();
                let scale = match self.pinch {
                    Some((scale, _)) => scale * by,
                    None => {
                        let serial = SERIAL_COUNTER.next_serial();
                        pointer.gesture_pinch_begin(
                            self,
                            &smithay::input::pointer::GesturePinchBeginEvent { serial, time, fingers: 2 },
                        );
                        by
                    }
                };
                self.pinch = Some((scale, Instant::now()));
                pointer.gesture_pinch_update(
                    self,
                    &smithay::input::pointer::GesturePinchUpdateEvent {
                        time,
                        delta: (0.0, 0.0).into(),
                        scale,
                        rotation: 0.0,
                    },
                );
                pointer.frame(self);
            }
            Said::Wheel(dx, dy) => {
                let time = self.time();
                let mut frame = AxisFrame::new(time).source(smithay::backend::input::AxisSource::Wheel);
                let parts = [(smithay::backend::input::Axis::Horizontal, dx), (smithay::backend::input::Axis::Vertical, -dy)];
                let mut any = false;
                for (left, (axis, by)) in self.scrolled.iter_mut().zip(parts) {
                    let step = whole_steps(left, by);
                    if step != 0 {
                        any = true;
                        frame = frame.value(axis, f64::from(step) / 8.0).v120(axis, step);
                    }
                }
                if !any {
                    return;
                }
                let pointer = self.pointer.clone();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            Said::Close => {
                if let Some(pid) = self.windows[at].pid {
                    self.ending.asked(pid);
                    self.not_quit(pid);
                }
                self.windows[at].toplevel.close()
            }
            Said::Timing(delay, interval) => {
                let rate = if interval > 0.0 { (1.0 / interval).round() as i32 } else { 25 };
                self.keyboard.change_repeat_info(rate.clamp(1, 100), (delay * 1000.0) as i32);
            }
        }
    }

    fn focus(&mut self, at: usize, focused: bool) {
        let window = &mut self.windows[at];
        window.focused = focused;
        match window.toplevel.clone() {
            Shell::Xdg(toplevel) => {
                toplevel.with_pending_state(|state| {
                    if focused {
                        state.states.set(xdg_toplevel::State::Activated);
                    } else {
                        state.states.unset(xdg_toplevel::State::Activated);
                    }
                });
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
            Shell::X11(window) => {
                let _ = window.set_activated(focused);
                if focused {
                    self.x11.raise(&window);
                    self.x11.focus(&window);
                } else {
                    self.x11.unfocus(&window);
                }
            }
        }
        let serial = SERIAL_COUNTER.next_serial();
        if focused {
            self.take_clipboard();
            let target = self.keyboard_target(at);
            let keyboard = self.keyboard.clone();
            keyboard.set_focus(self, target, serial);
        } else {
            self.keys_up(at);
            let keyboard = self.keyboard.clone();
            self.dismiss_popups(at);
            if self.keyboard.current_focus().is_some_and(|f| self.window_of(&f) == Some(at)) {
                keyboard.set_focus(self, None, serial);
                // Smithay says where the keyboard comes, not that it goes.
                self.typing.focus(None);
                self.say_typing();
            }
        }
    }

    fn keyboard_target(&self, at: usize) -> Option<WlSurface> {
        let window = &self.windows[at];
        window.grabbing.last().cloned().or_else(|| window.toplevel.wl_surface())
    }

    /// Those of the modifiers `with` that window `at`'s keyboard is not
    /// holding already, pressed.
    fn press_with(&mut self, at: usize, with: &[u32]) -> Vec<u32> {
        let with: Vec<u32> = with.iter().copied().filter(|m| !self.windows[at].held.contains(m)).collect();
        for &modifier in &with {
            self.send_key(modifier, true);
        }
        with
    }

    fn key(&mut self, at: usize, name: &str, down: bool) {
        let Some(code) = keys::code(name) else {
            return;
        };
        // Copied elsewhere since this window had the keyboard, which it
        // need not have lost: by a command, or chosen in the history.
        if down && keys::pastes(code, self.windows[at].command, &self.windows[at].held) {
            self.take_clipboard();
        }
        if keys::is_super(code) {
            self.windows[at].command = down;
            return;
        }
        // Let go of a key pressed as Command's: with the modifiers it
        // was sent with.
        if !down {
            if let Some(i) = self.windows[at].commanded.iter().position(|(c, ..)| *c == code) {
                let (_, key, with) = self.windows[at].commanded.remove(i);
                self.windows[at].held.retain(|&c| c != code);
                self.send_key(key, false);
                for modifier in with.into_iter().rev() {
                    self.send_key(modifier, false);
                }
                return;
            }
        }
        // Option, which the app thinks is up already.
        if !down && self.windows[at].lifted.contains(&code) {
            self.windows[at].lifted.retain(|&c| c != code);
            return;
        }
        // With Option held, only a word's keys come as Command's.
        let option = |c: &u32| keys::is_option(*c);
        let window = &self.windows[at];
        if down && window.command && (window.held.iter().any(option) || !window.lifted.is_empty()) {
            if window.held.contains(&code) {
                return;
            }
            if let Some(chord) = keys::word_as(code, window.terminal) {
                // Ctrl first: Alt pressed and let go of alone is a menu bar.
                let with = self.press_with(at, chord.with);
                let window = &mut self.windows[at];
                let up: Vec<u32> = window.held.extract_if(.., |c| keys::is_option(*c)).collect();
                window.held.push(code);
                window.lifted.extend(&up);
                for option in up {
                    self.send_key(option, false);
                }
                self.send_key(chord.key, true);
                self.windows[at].commanded.push((code, chord.key, with));
                return;
            }
        } else if down && self.windows[at].command && !keys::is_modifier(code) {
            // Held down: the app repeats it itself.
            if self.windows[at].held.contains(&code) {
                return;
            }
            // Quits the app, whatever its own key for that is.
            if code == keys::Q && !self.windows[at].held.iter().any(|&c| keys::is_modifier(c)) && !self.quit(at) {
                return;
            }
            if let Some(chord) = keys::command_as(code, self.windows[at].terminal) {
                if let Some((with, key)) = chord.first {
                    let with = self.press_with(at, with);
                    self.send_key(key, true);
                    self.send_key(key, false);
                    for modifier in with.into_iter().rev() {
                        self.send_key(modifier, false);
                    }
                }
                let with = self.press_with(at, chord.with);
                self.windows[at].held.push(code);
                self.send_key(chord.key, true);
                self.windows[at].commanded.push((code, chord.key, with));
                return;
            }
        }
        if down && !keys::is_modifier(code) {
            for option in std::mem::take(&mut self.windows[at].lifted) {
                self.windows[at].held.push(option);
                self.send_key(option, true);
            }
        }
        let held = &mut self.windows[at].held;
        if down {
            // The app repeats a held key itself, at the pace it was told.
            if held.contains(&code) {
                return;
            }
            held.push(code);
        } else {
            held.retain(|&c| c != code);
        }
        self.send_key(code, down);
    }

    /// Text typed into window `at`. A key on a keyboard sends its text
    /// after the key itself, which the app has had and typed by: that
    /// text is passed over, known by the key still being down. Text that
    /// comes alone, from the on-screen keyboard, is typed here, each
    /// character by the key the layout has it on (with Shift or AltGr).
    fn text(&mut self, at: usize, text: &str) {
        if self.windows[at].held.iter().any(|&code| !keys::is_modifier(code)) {
            return;
        }
        let keyboard = self.keyboard.clone();
        let keys: Vec<Result<(u32, &'static [u32]), char>> = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().unwrap();
            // Safety: the keymap is only read here, while the lock is held.
            let keymap = unsafe { xkb.keymap() };
            text.chars().map(|c| keys::find(keymap, c).ok_or(c)).collect()
        });
        // Emoji are several characters that belong together.
        if keys.iter().any(Result::is_err) && self.typing.put(text) {
            return;
        }
        for (code, with) in keys.into_iter().flatten() {
            for &modifier in with {
                self.send_key(modifier, true);
            }
            self.send_key(code, true);
            self.send_key(code, false);
            for &modifier in with.iter().rev() {
                self.send_key(modifier, false);
            }
        }
    }

    pub(crate) fn send_key(&mut self, code: u32, down: bool) {
        let state = if down {
            smithay::backend::input::KeyState::Pressed
        } else {
            smithay::backend::input::KeyState::Released
        };
        let time = self.time();
        let keyboard = self.keyboard.clone();
        keyboard.input::<(), _>(
            self,
            (code + 8).into(),
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, _, _| FilterResult::Forward,
        );
    }

    /// The surface under (`x`, `y`) of window `at`, in its points, and where
    /// its top left is.
    pub(crate) fn surface_under(&self, at: usize, x: f64, y: f64) -> Option<(WlSurface, Point<i32, Logical>)> {
        let window = &self.windows[at];
        let point = Point::<f64, Logical>::from((x, y));
        for popup in window.placed_popups.iter().rev() {
            if let Some(found) = taking(&popup.surface, popup.origin, point) {
                return Some(found);
            }
        }
        let root = window.toplevel.wl_surface()?;
        let g = compose::geometry(&root);
        taking(&root, (-g.loc.x, -g.loc.y).into(), point)
    }

    /// The pointer is at (`x`, `y`) of window `at`, in the screen's pixels.
    pub(crate) fn motion(&mut self, at: usize, x: f64, y: f64) {
        self.hold.at = (x, y);
        let unit = self.unit(at);
        let (x, y) = (x / unit, y / unit);
        let focus = self
            .surface_under(at, x, y)
            .map(|(surface, origin)| (surface, origin.to_f64()));
        if self.touch.down {
            return self.finger_moved(focus, (x, y));
        }
        self.under = Some(self.windows[at].key);
        let pointer = self.pointer.clone();
        // Where it is already, as it is said to be before each step of a
        // wheel. To Xwayland that is another device's turn, and an app
        // that counts a wheel's steps itself (Steam) starts anew at each.
        // What is dragged is told all the same.
        let on = (focus.clone(), (x, y));
        if focus.is_some() && self.moved_to.as_ref() == Some(&on) && !pointer.is_grabbed() && pointer.current_focus() == on.0.as_ref().map(|(surface, _)| surface.clone()) {
            return;
        }
        self.moved_to = Some(on);
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.time();
        pointer.motion(self, focus, &MotionEvent { location: (x, y).into(), serial, time });
        pointer.frame(self);
    }

    fn button(&mut self, at: usize, button: i64, down: bool) {
        // A click outside a menu that has the keyboard closes the menus.
        if down && !self.windows[at].grabbing.is_empty() {
            let unit = self.unit(at);
            let location = Point::<f64, Logical>::from((self.hold.at.0 / unit, self.hold.at.1 / unit));
            let inside = self.windows[at]
                .placed_popups
                .iter()
                .any(|popup| popup.rect.to_f64().contains(location));
            if !inside {
                self.dismiss_popups(at);
                return;
            }
        }
        let Some(code) = keys::button(button) else {
            return;
        };
        if down {
            self.pressed_at(at, self.hold.at.1);
        }
        if button == 1 && self.finger(at, down) {
            return;
        }
        let state = if down {
            smithay::backend::input::ButtonState::Pressed
        } else {
            smithay::backend::input::ButtonState::Released
        };
        let serial = SERIAL_COUNTER.next_serial();
        let time = self.time();
        let pointer = self.pointer.clone();
        pointer.button(self, &ButtonEvent { serial, time, button: code, state });
        pointer.frame(self);
    }

    fn dismiss_popups(&mut self, at: usize) {
        let window = &mut self.windows[at];
        for popup in window.popups.drain(..).rev() {
            popup.send_popup_done();
        }
        window.grabbing.clear();
        window.placed_popups.clear();
        window.dirty = true;
        // The keyboard is the window's again: the app destroys the menu
        // only once it is gone from here (`popup_destroyed`).
        if window.focused && matches!(window.toplevel, Shell::Xdg(_)) {
            let (target, keyboard) = (self.keyboard_target(at), self.keyboard.clone());
            keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
        }
        let window = &self.windows[at];
        // X11's are told by the keyboard going, and it is back at once.
        if let Shell::X11(shown) = window.toplevel.clone() {
            if window.focused && !window.x11_popups.is_empty() {
                self.x11.unfocus(&shown);
                self.x11.focus(&shown);
            }
        }
    }

    // ---- X11 windows (`x11.rs`) -------------------------------------------

    fn x11_at(&self, window: &X11Surface) -> Option<usize> {
        self.windows.iter().position(|w| matches!(&w.toplevel, Shell::X11(x) if x == window))
    }

    /// Is `window` one shown as a window here.
    pub(crate) fn x11_has(&self, window: &X11Surface) -> bool {
        self.x11_at(window).is_some()
    }

    /// An X11 window asked to be shown: a window here, at the size it
    /// asked for until the window manager says one. A menu or a tooltip
    /// that is not override-redirect (`x11::over_window`) is shown over the
    /// window of its app's it is for, as those that are.
    pub(crate) fn x11_shown(&mut self, window: X11Surface) {
        if self.x11_has(&window) {
            return;
        }
        if crate::x11::over_window(&window) && self.x11_owner(&window).is_some() {
            self.x11_popup(window);
            return;
        }
        // Asked again with each window: the screen may have been turned,
        // or be another by now.
        if let Some((screen, scale)) = self.display.screen() {
            self.screen = screen;
            self.rescale(scale);
        }
        self.x11.read_first(&window);
        let size = crate::x11::first_size(window.geometry(), FIRST_SIZE);
        let _ = window.configure(Rectangle::new((0, 0).into(), size.into()));
        let title = plain(&window.title());
        // The app's process, as the X server knows it (not the one inside
        // a Flatpak sandbox, which a window may say).
        let pid = window.get_client_pid().ok().map(|pid| pid as i32);
        // A dialog shown before its window (VLC's question about privacy)
        // would be made as large as an app's window is.
        let early = crate::x11::of_another(&window) && !self.is_over(&Shell::X11(window.clone()), pid);
        let fixed = (early || !crate::x11::resizable(&window)).then_some(size);
        let points = if fixed.is_some() { crate::x11::points(size, self.scale) } else { size };
        let told = self.title_opening(&Shell::X11(window.clone()), pid, &title);
        let Some(key) = self.open_sized(&told, points, fixed.is_some()) else {
            let _ = window.close();
            return;
        };
        if let Some(pid) = pid {
            self.ending.opened(pid);
        }
        let mut shown = Window::new(key, Shell::X11(window.clone()), pid);
        shown.title = title;
        shown.fixed = fixed;
        shown.covering = size.0 >= self.screen.0 && size.1 >= self.screen.1;
        self.windows.push(shown);
        self.say_children(self.windows.len() - 1);
        self.x11_named(&window);
        self.fit_screen();
        let first = crate::x11::first(&window);
        if first.fullscreen {
            self.x11_fullscreen(window, true);
        } else if first.maximised {
            self.asked(&Shell::X11(window), Asked::Zoom);
        }
    }

    /// A window of the display server's for an app's, of `size` points: an
    /// X11 app's of a `fixed` size is as many as its pixels are, and any
    /// other X11 app's as many as its numbers say, the app being asked to
    /// fill it.
    fn open_sized(&mut self, title: &str, (w, h): (i32, i32), fixed: bool) -> Option<u64> {
        // For the files dragged over it.
        self.display.follow();
        self.display.open(title, w as i64, h as i64, !fixed)
    }

    /// The app of an X11 window shown asks for `size`: given where its
    /// size is fixed, or no longer is. A window here is resizable or not,
    /// and as large as it was asked for, from when it is opened: the app's
    /// is shown in another. Any other keeps the size it was given.
    pub(crate) fn x11_resized(&mut self, window: &X11Surface, size: (i32, i32)) {
        let Some(at) = self.x11_at(window) else {
            return;
        };
        // One fixed as it was shown before its window (`x11_shown`) stays so.
        let fixed = (crate::x11::of_another(window) || !crate::x11::resizable(window)).then_some(size);
        let same = self.windows[at].fixed == fixed;
        if self.windows[at].fixed.is_none() || same || window.is_fullscreen() || size.0 <= 0 || size.1 <= 0 {
            let _ = window.configure(None);
            return;
        }
        self.x11_reopen(at, window, size, fixed);
    }

    /// The app of an X11 window that was opened as one of any size now
    /// fixes it at `size`: shown so, where it is another than it has. One
    /// that fixes the size it was given keeps its window.
    pub(crate) fn x11_fixed(&mut self, window: &X11Surface, size: (i32, i32)) {
        let has = window.geometry().size;
        let Some(at) = self.x11_at(window).filter(|at| self.windows[*at].fixed.is_none()) else {
            return;
        };
        if window.is_fullscreen() || crate::x11::given((has.w, has.h), Some(size)) == size {
            return;
        }
        self.x11_reopen(at, window, size, Some(size));
    }

    fn x11_reopen(&mut self, at: usize, window: &X11Surface, size: (i32, i32), fixed: Option<(i32, i32)>) {
        let points = if fixed.is_some() { crate::x11::points(size, self.scale) } else { size };
        if !self.reopen(at, points, fixed) {
            return;
        }
        let _ = window.configure(Rectangle::new((0, 0).into(), size.into()));
        self.x11_named(window);
        self.fit_screen();
    }

    /// Window `at` shown in another of the display server's, of `size`
    /// points, `fixed` or not. False where it would give none.
    fn reopen(&mut self, at: usize, size: (i32, i32), fixed: Option<(i32, i32)>) -> bool {
        let window = &self.windows[at];
        let (shell, pid, title) = (window.toplevel.clone(), window.pid, window.title.clone());
        let title = self.title_opening(&shell, pid, &title);
        let Some(key) = self.open_sized(&title, size, fixed.is_some()) else {
            return false;
        };
        // Its menus' windows are over the one that goes.
        self.close_popups(at);
        let shown = &mut self.windows[at];
        let before = std::mem::replace(&mut shown.key, key);
        shown.fixed = fixed;
        // Said of the window before, or drawn for it.
        shown.own_frame = None;
        shown.reading = None;
        shown.app = None;
        shown.picture.forget();
        shown.told = None;
        shown.shared.clear();
        shown.shared_on = false;
        shown.dirty = true;
        self.close_shown(before);
        self.say_children(at);
        true
    }

    /// A Wayland app's window, its first commit made: opened at the size it
    /// fixed, where it did, and otherwise at `first`, which the window
    /// manager then says its own of.
    fn xdg_opened(&mut self, coming: Coming, first: (i32, i32)) {
        let surface = coming.surface;
        if let Some((screen, scale)) = self.display.screen() {
            self.screen = screen;
            self.rescale(scale);
        }
        let fixed = fixed_size(surface.wl_surface());
        let title = title_of(&surface);
        let pid = surface
            .wl_surface()
            .client()
            .and_then(|client| client.get_credentials(&self.dh).ok())
            .map(|credentials| credentials.pid);
        let told = self.title_opening(&Shell::Xdg(surface.clone()), pid, &title);
        let least = crate::frames::least(&Shell::Xdg(surface.clone()), self.scale);
        let size = fixed.unwrap_or((first.0.max(least.0), first.1.max(least.1)));
        let Some(key) = self.open_sized(&told, size, fixed.is_some()) else {
            surface.send_close();
            return;
        };
        if let Some(pid) = pid {
            self.ending.opened(pid);
        }
        let mut window = Window::new(key, Shell::Xdg(surface.clone()), pid);
        window.title = title;
        window.fixed = fixed;
        self.windows.push(window);
        self.tell_least(self.windows.len() - 1);
        self.app_id_changed(surface.clone());
        if let Some(size) = fixed {
            surface.with_pending_state(|state| state.size = Some(size.into()));
        }
        // Asked for before there was a window to ask it of.
        let shell = Shell::Xdg(surface);
        if coming.fullscreen {
            self.fullscreen(shell.clone(), true);
        }
        for what in coming.asked {
            self.asked(&shell, what);
        }
    }

    /// A Wayland app that fixes its window's size only once it is open, or
    /// another, or none any more: shown in another, as an X11 one is
    /// (`x11_resized`).
    ///
    /// Another size than it draws is waited for: GTK 3 fixes its window at
    /// one too large by its shadow for a moment, and the window was shown in
    /// another and back (GIMP's welcome).
    fn xdg_refixed(&mut self, surface: &WlSurface) {
        let Some(at) = self.windows.iter().position(|w| matches!(&w.toplevel, Shell::Xdg(t) if t.wl_surface() == surface))
        else {
            return;
        };
        let Shell::Xdg(toplevel) = self.windows[at].toplevel.clone() else {
            return;
        };
        let (before, fixed) = (self.windows[at].fixed, fixed_size(surface));
        let told = toplevel.with_pending_state(|state| {
            (!state.states.contains(xdg_toplevel::State::Fullscreen)).then_some(state.size)
        });
        let drawn = compose::geometry(surface).size;
        if before.is_some() && before != fixed && fixed.is_some_and(|size| size != (drawn.w, drawn.h)) {
            if self.windows[at].refixing.get_or_insert_with(Instant::now).elapsed() < REFIXED {
                return;
            }
        }
        self.windows[at].refixing = None;
        // Not while it fills the screen, nor for the size it has already.
        let Some(told) = told.filter(|_| before != fixed) else {
            return;
        };
        let told: Option<(i32, i32)> = told.map(|size| (size.w, size.h));
        if before.is_none() && told == fixed {
            return;
        }
        let Some(size) = fixed.or(told) else {
            return;
        };
        if !self.reopen(at, size, fixed) {
            return;
        }
        self.app_id_changed(toplevel.clone());
        self.windows[at].waiting = None;
        self.windows[at].wanted = None;
        toplevel.with_pending_state(|state| state.size = Some(size.into()));
        toplevel.send_configure();
    }

    /// A window became `size`, which the screen as last heard of has no
    /// room for: it was turned, or is another.
    fn turned_screen(&mut self, size: (i32, i32)) {
        if size.0 <= self.screen.0 && size.1 <= self.screen.1 {
            return;
        }
        if let Some((screen, _)) = self.display.screen().filter(|(screen, _)| *screen != self.screen) {
            self.screen = screen;
            self.fit_screen();
        }
    }

    /// Tell apps of a screen as large as the real one, or as the largest
    /// X11 window where that is larger. X keeps the pointer within its
    /// screen, and every X11 window is at that screen's corner: in one
    /// reaching past it, all beyond would be clicked at the screen's edge.
    fn fit_screen(&mut self) {
        let windows = self.windows.iter().filter_map(|w| match &w.toplevel {
            Shell::X11(window) => Some(window.geometry().size),
            Shell::Xdg(_) => None,
        });
        let mode = screen_mode(screen_for(self.screen, windows.map(|size| (size.w, size.h))));
        let before = self.output.current_mode();
        if before == Some(mode) {
            return;
        }
        self.tell_output(mode);
        self.output.set_preferred(mode);
        if let Some(before) = before {
            self.output.delete_mode(before);
        }
    }

    /// The window an X11 window over another (a menu, a tooltip) is drawn
    /// in: the one it says it is for, else the X11 window with the
    /// keyboard, else the newest.
    fn x11_owner(&self, window: &X11Surface) -> Option<usize> {
        let is_x11 = |w: &Window| matches!(w.toplevel, Shell::X11(_));
        if let Some(parent) = window.is_transient_for() {
            let found = self.windows.iter().position(|w| {
                matches!(&w.toplevel, Shell::X11(x) if x.window_id() == parent)
                    || w.x11_popups.iter().any(|p| p.window_id() == parent)
            });
            if found.is_some() {
                return found;
            }
        }
        // Its app's own, before another's.
        let pid = window.get_client_pid().ok().map(|pid| pid as i32);
        let own = |w: &Window| is_x11(w) && pid.is_some() && w.pid == pid;
        let windows = || self.windows.iter();
        windows()
            .position(|w| w.focused && own(w))
            .or_else(|| windows().rposition(own))
            .or_else(|| windows().position(|w| w.focused && is_x11(w)))
            .or_else(|| windows().rposition(is_x11))
    }

    /// An X11 window its app places itself shown: over the one it is for.
    /// With none to be over it is the app's window: a picture shown while
    /// it starts, a game as large as the screen.
    pub(crate) fn x11_popup(&mut self, window: X11Surface) {
        let Some(at) = self.x11_owner(&window) else {
            let size = window.geometry().size;
            if size.w >= ALONE && size.h >= ALONE {
                self.x11_shown(window);
            }
            return;
        };
        if !self.windows[at].x11_popups.contains(&window) {
            self.windows[at].x11_popups.push(window);
            self.x11_popup_opens(at);
        }
        self.windows[at].dirty = true;
    }

    /// An X11 window hidden or gone: its window closed, or, a menu, no
    /// longer drawn.
    pub(crate) fn x11_gone(&mut self, window: &X11Surface) {
        if let Some(at) = self.x11_at(window) {
            self.close_window(at);
            self.fit_screen();
            return;
        }
        for w in &mut self.windows {
            let before = w.x11_popups.len();
            w.x11_popups.retain(|p| p != window);
            if w.x11_popups.len() != before {
                w.dirty = true;
            }
        }
    }

    /// An X11 window moved or resized itself: drawn again where it is.
    pub(crate) fn x11_moved(&mut self, window: &X11Surface) {
        for w in &mut self.windows {
            if matches!(&w.toplevel, Shell::X11(x) if x == window) || w.x11_popups.contains(window) {
                w.dirty = true;
            }
        }
    }

    /// An X11 window's title and app said to the window manager: its app
    /// by its class (`WM_CLASS`), else by the Flathub app it runs in.
    pub(crate) fn x11_named(&mut self, window: &X11Surface) {
        let Some(at) = self.x11_at(window) else {
            return;
        };
        let title = plain(&window.title());
        if self.windows[at].title != title {
            self.windows[at].title = title;
            self.say_title(at);
        }
        self.say_app(at, &[window.class(), window.instance()]);
    }

    pub(crate) fn x11_fullscreen(&mut self, window: X11Surface, on: bool) {
        self.fullscreen(Shell::X11(window), on);
    }

    /// An X11 window's surface known: drawn, and given the keyboard
    /// where its window has it.
    pub(crate) fn x11_associated(&mut self, window: &X11Surface, surface: WlSurface) {
        let shown = self.x11_at(window);
        let over = self.windows.iter().position(|w| w.x11_popups.contains(window));
        if let Some(at) = shown.or(over) {
            self.windows[at].dirty = true;
        }
        if shown.is_some_and(|at| self.windows[at].focused) {
            let keyboard = self.keyboard.clone();
            keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
        }
    }

    // ---- Drawing -----------------------------------------------------------

    /// Each window something changed in, drawn again and shown.
    pub fn present(&mut self) {
        self.show_cursor();
        for at in 0..self.windows.len() {
            if !self.windows[at].dirty {
                continue;
            }
            self.windows[at].dirty = false;
            let Some(root) = self.windows[at].toplevel.wl_surface() else {
                continue;
            };
            let g = compose::geometry(&root);
            if g.size.w <= 0 || g.size.h <= 0 {
                continue;
            }
            let unit = self.unit(at);
            let (w, h) = (compose::pixels_in(g.size.w, unit) as usize, compose::pixels_in(g.size.h, unit) as usize);
            // Its frame, the app's or the window manager's, as it is shown.
            let own = match &self.windows[at].toplevel {
                Shell::Xdg(_) => draws_own_frame(false, frame_asked(&root), false),
                Shell::X11(window) => draws_own_frame(true, None, window.is_decorated() || window.is_override_redirect()),
            };
            let mut drawn = compose::placed(&root, (-g.loc.x, -g.loc.y).into());
            // The popups, in windows of their own, or here.
            let placed = self.popups_placed(at);
            let apart = self.windows[at].room.is_some();
            if apart || !self.windows[at].over.is_empty() {
                self.show_popups(at, &placed);
            }
            if !apart {
                for popup in &placed {
                    drawn.extend(compose::placed(&popup.surface, popup.origin));
                }
            }
            self.windows[at].placed_popups = placed;
            let drawn: Vec<_> = drawn
                .into_iter()
                .map(|(surface, at)| (surface.clone(), compose::target(&surface, at, unit)))
                .collect();

            // Straight from the app's GPU buffer, uncopied: a window that
            // is one surface drawn on the chip, with nothing over it.
            let alone = drawn.iter().filter(|(_, target)| !target.area.is_empty()).count() == 1;
            let through = (self.gpu_on && !self.windows[at].gpu_failed && alone && g.loc == (0, 0).into())
                .then(|| compose::gpu_buffer(&root, unit))
                .flatten()
                .filter(|(dmabuf, _)| crate::gpu::size(dmabuf) == (w, h));
            if let Some((dmabuf, buffer)) = through {
                // A menu over it changed, and not the window.
                let still = self.windows[at].shared_on && !compose::has_changed(&root);
                if still || self.show_from_gpu(at, dmabuf.clone(), buffer, w, h) {
                    self.frame_drawn(at, own, (w, h), Some(&dmabuf));
                    compose::passed(&root);
                    // Drawn whole, the next time it is drawn here.
                    self.windows[at].picture.forget();
                    for (surface, _) in &drawn {
                        compose::release(surface);
                    }
                    self.frame_done(at, root);
                    continue;
                }
                self.windows[at].gpu_failed = true;
                eprintln!("saule-wayland: the display server did not take an app's GPU buffers: its window is drawn here");
            }
            // Drawn here: what was drawn on the chip is read first.
            let window = &mut self.windows[at];
            window.shared_on = false;
            if let (Some(area), Some(frame)) = (window.picture.draw(drawn, (w, h), false), &window.picture.frame) {
                let whole = area == frame.whole();
                self.display.show(window.key, &frame.data, w, h, (!whole).then_some(area));
            }
            self.frame_drawn(at, own, (w, h), None);
            self.frame_done(at, root);
        }
    }

    /// Show window `at`'s frame from the app's GPU buffer `buffer`: the
    /// display server is given the buffers it has not been given yet (the
    /// app draws in a few in turn), and shows that one. False where it
    /// will not.
    fn show_from_gpu(&mut self, at: usize, dmabuf: Dmabuf, buffer: WlBuffer, w: usize, h: usize) -> bool {
        let window = &mut self.windows[at];
        let key = window.key;
        let known = window.shared.iter().position(|(b, d)| *b == buffer && crate::gpu::size(d) == (w, h));
        let index = match known {
            Some(index) if window.shared_on => index,
            _ => {
                window.shared.retain(|(b, d)| b.is_alive() && *b != buffer && crate::gpu::size(d) == (w, h));
                window.shared.push((buffer, dmabuf));
                if window.shared.len() > 4 {
                    window.shared.remove(0);
                }
                let buffers: Vec<Dmabuf> = window.shared.iter().map(|(_, d)| d.clone()).collect();
                let index = buffers.len() - 1;
                if !self.display.attach_shared(key, w, h, &buffers) {
                    return false;
                }
                self.windows[at].shared_on = true;
                index
            }
        };
        self.display.commit_shared(key, index, w, h)
    }

    /// Window `at` was drawn: each of its surfaces may draw its next frame.
    fn frame_done(&mut self, at: usize, root: WlSurface) {
        let window = &self.windows[at];
        let mut surfaces = vec![root];
        surfaces.extend(window.popups.iter().map(|p| p.wl_surface().clone()));
        surfaces.extend(window.x11_popups.iter().filter_map(|p| p.wl_surface()));
        for surface in surfaces {
            self.surface_drawn(&surface);
        }
    }

    /// `surface` was drawn, and what is in it: its app may draw the next.
    pub(crate) fn surface_drawn(&self, surface: &WlSurface) {
        let time = self.time();
        with_surface_tree_downward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            |_, states, _| {
                for callback in states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.drain(..) {
                    callback.done(time);
                }
            },
            |_, _, _| true,
        );
    }
}

/// Keep what `surface` committed as pixels of our own, and give the app
/// its buffer back.
fn take_buffer(surface: &WlSurface) {
    with_states(surface, |states| {
        let (assignment, scale, damage) = {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let current = attributes.current();
            // Taken out: what is left there is added to by every commit after.
            let damage: Vec<(bool, Area)> = current
                .damage
                .drain(..)
                .map(|d| match d {
                    Damage::Surface(r) => (false, Area::of(r.loc.x, r.loc.y, r.size.w, r.size.h)),
                    Damage::Buffer(r) => (true, Area::of(r.loc.x, r.loc.y, r.size.w, r.size.h)),
                })
                .collect();
            (current.buffer.take(), current.buffer_scale, damage)
        };
        states.data_map.insert_if_missing(SurfacePixels::default);
        let pixels = states.data_map.get::<SurfacePixels>().expect("just inserted");
        pixels.borrow_mut().scale = scale;
        // In the buffer's pixels, `(w, h)` of them, whichever it was said in.
        let view = *states.cached_state.get::<smithay::wayland::viewporter::ViewportCachedState>().current();
        let said = |(w, h): (usize, usize)| {
            damage.iter().fold(None, |all: Option<Area>, (own, area)| {
                let area = match (own, view.size()) {
                    (true, _) => *area,
                    (false, None) => area.times((f64::from(scale), f64::from(scale))),
                    (false, Some(size)) if view.src.is_none() && size.w > 0 && size.h > 0 => {
                        area.times((w as f64 / f64::from(size.w), h as f64 / f64::from(size.h)))
                    }
                    (false, Some(_)) => Area::of(0, 0, w as i32, h as i32),
                };
                Some(all.map_or(area, |b| b.union(area)))
            })
        };
        match assignment {
            // Drawn on the app's chip: the buffer is kept, not read — it
            // may go to the display server as it is (`present`).
            Some(BufferAssignment::NewBuffer(buffer)) if get_dmabuf(&buffer).is_ok() => {
                let Ok(dmabuf) = get_dmabuf(&buffer).cloned() else {
                    return;
                };
                let (w, h) = crate::gpu::size(&dmabuf);
                let mut p = pixels.borrow_mut();
                let whole = Area::of(0, 0, w as i32, h as i32);
                let same = p.w == w && p.h == h && p.data.len() == w * h;
                let changed = match said((w, h)) {
                    Some(area) if same => area.within(whole),
                    _ => whole,
                };
                if !same {
                    p.data = vec![0; w * h];
                    p.behind = true;
                }
                p.w = w;
                p.h = h;
                p.opaque = dmabuf.format().code == Fourcc::Xrgb8888;
                if !changed.is_empty() {
                    p.changed = Some(p.changed.map_or(changed, |c| c.union(changed)));
                    p.unread = Some(p.unread.map_or(changed, |c| c.union(changed)));
                }
                if let Some((_, old)) = p.gpu.replace((dmabuf, buffer.clone())) {
                    if old != buffer {
                        p.released.push(old);
                    }
                }
                drop(p);
                ensure_viewport_valid(states, (w as i32 / scale.max(1), h as i32 / scale.max(1)).into());
            }
            Some(BufferAssignment::NewBuffer(buffer)) => {
                // From the chip to memory: what was drawn there is behind.
                {
                    let mut p = pixels.borrow_mut();
                    if let Some((_, old)) = p.gpu.take() {
                        old.release();
                        p.behind = true;
                    }
                }
                let _ = with_buffer_contents(&buffer, |ptr, len, data| {
                    // SAFETY: the pool is mapped for `len` bytes while this
                    // runs, as Smithay guarantees.
                    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
                    let (w, h) = (data.width.max(0) as usize, data.height.max(0) as usize);
                    let stride = data.stride.max(0) as usize;
                    let offset = data.offset.max(0) as usize;
                    let opaque = data.format == wl_shm::Format::Xrgb8888;
                    if data.format != wl_shm::Format::Argb8888 && !opaque {
                        return;
                    }
                    let mut p = pixels.borrow_mut();
                    let whole = Area::of(0, 0, w as i32, h as i32);
                    // What changed: what the app says, where its pixels
                    // are the size they were; else all of them.
                    let same = p.w == w && p.h == h && p.data.len() == w * h && !p.behind;
                    p.behind = false;
                    let changed = match said((w, h)) {
                        Some(area) if same => area.within(whole),
                        _ => whole,
                    };
                    if !same {
                        p.data = vec![0; w * h];
                    }
                    // Only the rows and columns that changed are copied.
                    let (x, y, cw, ch) = changed.rect();
                    for row in y..y + ch {
                        let start = offset + row * stride + x * 4;
                        let dst = &mut p.data[row * w + x..row * w + x + cw];
                        match bytes.get(start..start + cw * 4) {
                            Some(line) => {
                                for (d, b) in dst.iter_mut().zip(line.chunks_exact(4)) {
                                    *d = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                                }
                            }
                            None => dst.fill(0),
                        }
                    }
                    p.w = w;
                    p.h = h;
                    p.opaque = opaque;
                    if !changed.is_empty() {
                        p.changed = Some(p.changed.map_or(changed, |c| c.union(changed)));
                    }
                    ensure_viewport_valid(states, (w as i32 / scale.max(1), h as i32 / scale.max(1)).into());
                });
                buffer.release();
            }
            Some(BufferAssignment::Removed) => {
                let mut p = pixels.borrow_mut();
                if let Some((_, old)) = p.gpu.take() {
                    old.release();
                }
                for old in p.released.drain(..) {
                    old.release();
                }
                *p = Pixels::default();
            }
            None => {}
        }
    });
}

// ---- Smithay's handlers ------------------------------------------------------

impl CompositorHandler for State {
    fn new_surface(&mut self, surface: &WlSurface) {
        self.scale_surface(surface);
        crate::unfinished::hold_back(surface);
    }

    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Xwayland is a client of Smithay's own making (`x11.rs`).
        if let Some(xwayland) = client.get_data::<XWaylandClientData>() {
            return &xwayland.compositor_state;
        }
        &client.get_data::<ClientState>().expect("every client has its state").compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        take_buffer(surface);
        match self.coming.iter().position(|c| c.surface.wl_surface() == surface) {
            Some(at) => {
                let coming = &mut self.coming[at];
                let chooses = !coming.fullscreen && coming.surface.parent().is_some() && fixed_size(surface).is_none();
                let drawn = compose::geometry(surface).size;
                if chooses && !coming.choosing {
                    coming.choosing = true;
                    coming.surface.send_configure();
                } else if !coming.choosing || drawn.w > 0 && drawn.h > 0 {
                    let first = if coming.choosing { (drawn.w, drawn.h) } else { FIRST_SIZE };
                    let coming = self.coming.remove(at);
                    self.xdg_opened(coming, first);
                }
            }
            None => self.xdg_refixed(surface),
        }
        // A toplevel or popup is first configured once it has committed:
        // a toplevel with the size the window manager gives it, waited
        // for a moment where it hasn't said one yet.
        for window in &mut self.windows {
            let Shell::Xdg(toplevel) = &window.toplevel else {
                continue;
            };
            if toplevel.wl_surface() == surface && !toplevel.is_initial_configure_sent() {
                let sized = toplevel.with_pending_state(|state| state.size.is_some());
                if sized {
                    window.waiting = None;
                    toplevel.send_configure();
                } else if window.waiting.is_none() {
                    window.waiting = Some(std::time::Instant::now());
                }
            }
            for popup in &window.popups {
                if popup.wl_surface() == surface && !popup.is_initial_configure_sent() {
                    let _ = popup.send_configure();
                }
            }
        }
        if let Some(at) = self.window_of(surface) {
            self.windows[at].dirty = true;
            if !self.quits.is_empty() {
                self.quit_drew(self.windows[at].pid, compose::share_changed(surface));
            }
        }
        self.cursors.changed(surface);
        self.drag.moved_icon(surface);
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg
    }

    fn client_pong(&mut self, client: smithay::wayland::shell::xdg::ShellClient) {
        self.quit_ponged(&client);
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            for tiled in [
                xdg_toplevel::State::TiledLeft,
                xdg_toplevel::State::TiledRight,
                xdg_toplevel::State::TiledTop,
                xdg_toplevel::State::TiledBottom,
            ] {
                state.states.set(tiled);
            }
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        self.coming.push(Coming { surface, choosing: false, fullscreen: false, asked: Vec::new() });
    }

    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        self.position(&surface, positioner);
        let parent = surface.get_parent_surface();
        match parent.and_then(|parent| self.window_of(&parent)) {
            Some(at) => self.windows[at].popups.push(surface),
            None => surface.send_popup_done(),
        }
    }

    fn grab(&mut self, surface: PopupSurface, _seat: WlSeat, _serial: Serial) {
        let Some(at) = self.window_of(surface.wl_surface()) else {
            return;
        };
        self.windows[at].grabbing.push(surface.wl_surface().clone());
        if self.windows[at].focused {
            let keyboard = self.keyboard.clone();
            keyboard.set_focus(self, Some(surface.wl_surface().clone()), SERIAL_COUNTER.next_serial());
        }
    }

    fn reposition_request(&mut self, surface: PopupSurface, positioner: PositionerState, token: u32) {
        self.position(&surface, positioner);
        surface.send_repositioned(token);
        let _ = surface.send_configure();
    }

    /// The app wants its window to fill the screen: the window manager is
    /// asked, and the window told it is fullscreen; the size comes with the
    /// configure the window manager sends as it lays the window out again.
    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        self.fullscreen(Shell::Xdg(surface), true);
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        self.fullscreen(Shell::Xdg(surface), false);
    }

    fn minimize_request(&mut self, surface: ToplevelSurface) {
        self.asked(&Shell::Xdg(surface), Asked::Minimise);
    }

    // Never told it is maximised, most apps ask the same each time: the
    // window manager's zoom, in and out.
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        self.asked(&Shell::Xdg(surface), Asked::Zoom);
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        self.asked(&Shell::Xdg(surface), Asked::Unzoom);
    }

    fn move_request(&mut self, surface: ToplevelSurface, _seat: WlSeat, _serial: Serial) {
        self.asked(&Shell::Xdg(surface), Asked::Move);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.coming.retain(|c| c.surface != surface);
        if let Some(at) = self.windows.iter().position(|w| w.toplevel == Shell::Xdg(surface.clone())) {
            self.close_window(at);
        }
    }

    fn popup_destroyed(&mut self, surface: PopupSurface) {
        for at in 0..self.windows.len() {
            let window = &mut self.windows[at];
            let before = window.popups.len();
            window.popups.retain(|p| p != &surface);
            window.grabbing.retain(|s| s != surface.wl_surface());
            if window.popups.len() != before {
                window.dirty = true;
                if window.focused {
                    let target = self.keyboard_target(at);
                    let keyboard = self.keyboard.clone();
                    keyboard.set_focus(self, target, SERIAL_COUNTER.next_serial());
                }
                return;
            }
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        let app_id = app_id(&surface);
        let shell = Shell::Xdg(surface.clone());
        let Some(at) = self.windows.iter().position(|w| w.toplevel == shell) else {
            return;
        };
        self.windows[at].terminal = keys::is_terminal(&app_id);
        self.say_app(at, &[app_id]);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        let title = title_of(&surface);
        if let Some(at) = self.windows.iter().position(|w| w.toplevel == Shell::Xdg(surface.clone())) {
            if self.windows[at].title != title {
                self.windows[at].title = title;
                self.say_title(at);
            }
        }
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.xdg_parented(surface);
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<State> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let client = focused.and_then(|s| self.dh.get_client(s.id()).ok());
        set_data_device_focus(&self.dh, seat, client.clone());
        set_primary_focus(&self.dh, seat, client);
        self.typing.focus(focused);
        self.say_typing();
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursors.wants(image);
    }
}

impl SelectionHandler for State {
    // The text is `Copies`' own, there when it is asked for.
    type SelectionUserData = ();

    fn new_selection(&mut self, ty: SelectionTarget, source: Option<SelectionSource>, _seat: Seat<Self>) {
        match source {
            Some(source) if clipboard::is_clipboard(ty) => self.copied(clipboard::From::Wayland, &source.mime_types()),
            Some(source) => self.marked(clipboard::From::Wayland, source.mime_types()),
            None => {}
        }
    }

    fn send_selection(&mut self, ty: SelectionTarget, mime: String, fd: OwnedFd, _seat: Seat<Self>, _: &()) {
        self.paste(clipboard::From::Wayland, ty, mime, fd);
    }
}

impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device
    }

    fn action_choice(&mut self, available: DndAction, preferred: DndAction) -> DndAction {
        self.drag_action(available, preferred)
    }
}

impl OutputHandler for State {}

impl XdgDecorationHandler for State {
    // The window manager's frame, unless the app asks to draw its own
    // (an Electron app with a frame of its own): then the app's alone,
    // never both.
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecorationMode::ServerSide));
        frame_said(toplevel.wl_surface(), false);
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: DecorationMode) {
        let own = mode == DecorationMode::ClientSide;
        let mode = if own { DecorationMode::ClientSide } else { DecorationMode::ServerSide };
        toplevel.with_pending_state(|state| state.decoration_mode = Some(mode));
        frame_said(toplevel.wl_surface(), own);
        self.frame_changed(toplevel.wl_surface());
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| state.decoration_mode = Some(DecorationMode::ServerSide));
        frame_said(toplevel.wl_surface(), false);
        self.frame_changed(toplevel.wl_surface());
        if toplevel.is_initial_configure_sent() {
            toplevel.send_pending_configure();
        }
    }
}

impl KdeDecorationHandler for State {
    fn kde_decoration_state(&self) -> &KdeDecorationState {
        &self.kde_decorations
    }

    fn request_mode(&mut self, surface: &WlSurface, decoration: &OrgKdeKwinServerDecoration, mode: WEnum<KdeSurfaceMode>) {
        let own = matches!(mode, WEnum::Value(KdeSurfaceMode::Client));
        decoration.mode(if own { KdeSurfaceMode::Client } else { KdeSurfaceMode::Server });
        frame_said(surface, own);
        self.frame_changed(surface);
    }
}

impl TabletSeatHandler for State {}

delegate_cursor_shape!(State);
delegate_compositor!(State);
delegate_shm!(State);
delegate_xdg_shell!(State);
delegate_data_device!(State);
delegate_output!(State);
delegate_xdg_decoration!(State);
delegate_kde_decoration!(State);
delegate_viewporter!(State);
delegate_dmabuf!(State);
delegate_pointer_gestures!(State);

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }

    /// An app's GPU buffer, taken where it is one plane in the plain
    /// layout of a format offered (`State::new`).
    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        let format = dmabuf.format();
        let fits = dmabuf.num_planes() == 1
            && format.modifier == Modifier::Linear
            && matches!(format.code, Fourcc::Argb8888 | Fourcc::Xrgb8888);
        if fits {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }
}

/// How many 120ths of a notch a wheel has turned, `by` more notches come
/// and `left` what was under one before. A touchpad scrolls by less than
/// that at a time, moved slowly: all of it counts.
fn whole_steps(left: &mut f64, by: f64) -> i32 {
    // Turned round, what was left of the other way is none of this.
    if *left * by < 0.0 {
        *left = 0.0;
    }
    let all = *left + by * 120.0;
    // A hair under a whole one is one: a tenth of a notch has no end in
    // binary.
    let whole = (all + all.signum() * 1e-6).trunc();
    *left = all - whole;
    whole as i32
}

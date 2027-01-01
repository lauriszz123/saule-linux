//! A Wayland app of the tests' own: windows of one colour, menus over
//! them, and what it was told of the pointer and the keyboard.

// Each file of tests uses a part of it.
#![allow(dead_code)]

pub mod drag;

use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use saule_ipc::Wire;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_subcompositor, wl_subsurface, wl_surface, wl_touch,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols::wp::idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1};
use wayland_protocols::wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3};
use wayland_protocols::xdg::activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1};
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use wayland_protocols::xdg::foreign::zv1::client::{zxdg_exported_v1, zxdg_exporter_v1, zxdg_imported_v1, zxdg_importer_v1};
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2, zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2};
use wayland_protocols::xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::x11::Bridge;

/// What the app was told, as it came.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    /// The pointer came to a surface (by its number), or moved on it.
    Enter(u32, f64, f64),
    Motion(f64, f64),
    Leave(u32),
    Button(u32, bool),
    Key(u32, bool),
    /// The keyboard came to a surface, or left it.
    Typing(u32),
    Typed,
    Touched(u32, f64, f64),
    Drawn(f64, f64),
    Lifted,
    TouchGone,
}

#[derive(Default)]
pub struct Client {
    /// Told it fills the screen.
    pub full: bool,
    pub globals: Vec<(u32, String, u32)>,
    pub compositor: Option<wl_compositor::WlCompositor>,
    pub shm: Option<wl_shm::WlShm>,
    pub shell: Option<xdg_wm_base::XdgWmBase>,
    pub seat: Option<wl_seat::WlSeat>,
    pub pointer: Option<wl_pointer::WlPointer>,
    /// The size its window was told last, in points.
    pub told: (i32, i32),
    /// How often a window of its was asked to close.
    pub closes: u32,
    /// Its last menu's place and size, and whether it is to be closed.
    pub menu: Option<(i32, i32, i32, i32)>,
    pub menu_done: bool,
    /// How many surfaces are waiting for their first configure, less those
    /// that had it.
    pub configured: u32,
    pub scale: Option<u32>,
    pub output_scale: i32,
    pub output_size: (i32, i32),
    pub events: Vec<Told>,
    /// The last token to come to the front with.
    pub token: Option<String>,
    /// Whether its text input is where the keyboard is, and the text put
    /// into it.
    pub field: bool,
    pub put: Vec<String>,
    pub drag: drag::Dragged,
    /// What its windows were named, for other apps; and whether a name it
    /// used is none.
    pub names: Vec<String>,
    pub unnamed: bool,
    /// The serial of the last button, key or enter.
    pub serial: u32,
    pub enter: u32,
}

pub struct App {
    pub connection: Connection,
    pub queue: EventQueue<Client>,
    pub client: Client,
    pub surface: wl_surface::WlSurface,
    pub shell: xdg_surface::XdgSurface,
    pub toplevel: xdg_toplevel::XdgToplevel,
    /// Its window at the display server.
    pub id: i64,
}

pub struct Menu {
    pub surface: wl_surface::WlSurface,
    pub shell: xdg_surface::XdgSurface,
    pub popup: xdg_popup::XdgPopup,
}

impl App {
    /// Connected, its globals there and its seat asked for.
    fn connect(bridge: &mut Bridge) -> (Connection, EventQueue<Client>, Client) {
        let stream = UnixStream::connect(bridge.folder.join("wayland-0")).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue::<Client>();
        connection.display().get_registry(&queue.handle(), ());
        let mut client = Client::default();
        bridge.until("the globals", |_| {
            turn(&connection, &mut queue, &mut client);
            (client.shell.is_some() && client.compositor.is_some() && client.shm.is_some() && client.pointer.is_some())
                .then_some(())
        });
        (connection, queue, client)
    }

    /// A window of `size` points, drawn in `colour` and with the keyboard.
    pub fn open(bridge: &mut Bridge, size: (i32, i32), colour: u32) -> App {
        let (connection, queue, client) = App::connect(bridge);
        App::window(bridge, connection, queue, client, size, colour, |_| {})
    }

    /// The same, `first` having said of its window what an app says before
    /// it is shown.
    pub fn open_as(bridge: &mut Bridge, size: (i32, i32), colour: u32, first: impl FnOnce(&xdg_toplevel::XdgToplevel)) -> App {
        let (connection, queue, client) = App::connect(bridge);
        App::window(bridge, connection, queue, client, size, colour, first)
    }

    fn window(
        bridge: &mut Bridge,
        connection: Connection,
        queue: EventQueue<Client>,
        client: Client,
        size: (i32, i32),
        colour: u32,
        first: impl FnOnce(&xdg_toplevel::XdgToplevel),
    ) -> App {
        let handle = queue.handle();
        let surface = client.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
        let toplevel = shell.get_toplevel(&handle, ());
        toplevel.set_title("Notes".into());
        first(&toplevel);
        let before = bridge.desk.opened;
        surface.commit();
        let mut app = App { connection, queue, client, surface, shell, toplevel, id: 0 };
        app.id = bridge.until("the window", |bridge| {
            app.turn();
            (bridge.desk.opened > before).then_some(bridge.desk.opened)
        });
        let scale = bridge.desk.scale;
        let pixels = |points: i32| Wire::Int((f64::from(points) * scale).round() as i64);
        bridge.say(app.id, "configure", vec![pixels(size.0), pixels(size.1)]);
        bridge.until("its size", |_| {
            app.turn();
            (app.client.told == size).then_some(())
        });
        let surface = app.surface.clone();
        app.draw(&surface, size, colour);
        bridge.say(app.id, "focus", vec![Wire::Bool(true)]);
        app.until(bridge, "its first frame", |app, bridge| {
            let drawn = bridge.desk.windows[&app.id].frames > 0;
            (drawn && app.client.events.iter().any(|e| matches!(e, Told::Typing(_)))).then_some(())
        });
        app
    }

    pub fn turn(&mut self) {
        turn(&self.connection, &mut self.queue, &mut self.client);
    }

    pub fn until<T>(&mut self, bridge: &mut Bridge, name: &str, mut what: impl FnMut(&mut App, &mut Bridge) -> Option<T>) -> T {
        bridge.until(name, |bridge| {
            self.turn();
            what(self, bridge)
        })
    }

    /// Served for a moment, with nothing in particular to come.
    pub fn rest(&mut self, bridge: &mut Bridge) {
        for _ in 0..20 {
            bridge.serve();
            self.turn();
        }
    }

    /// A picture of `size` pixels, `colour` all over.
    pub fn buffer(&self, (w, h): (i32, i32), colour: u32) -> wl_buffer::WlBuffer {
        let bytes: Vec<u8> = std::iter::repeat_n(colour.to_le_bytes(), (w * h) as usize).flatten().collect();
        self.buffer_of((w, h), &bytes)
    }

    pub fn buffer_of(&self, (w, h): (i32, i32), bytes: &[u8]) -> wl_buffer::WlBuffer {
        use std::io::Write;
        // SAFETY: a plain system call; the descriptor is new and ours.
        let memory = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"picture".as_ptr(), 0)) };
        let mut file = std::fs::File::from(memory);
        file.write_all(bytes).unwrap();
        let handle = self.queue.handle();
        let pool = self.client.shm.as_ref().unwrap().create_pool(file.as_fd(), bytes.len() as i32, &handle, ());
        pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &handle, ())
    }

    /// `surface` shown as `size` of `colour`.
    pub fn draw(&self, surface: &wl_surface::WlSurface, size: (i32, i32), colour: u32) {
        surface.attach(Some(&self.buffer(size, colour)), 0, 0);
        surface.damage_buffer(0, 0, size.0, size.1);
        surface.commit();
    }

    pub fn surface(&self) -> wl_surface::WlSurface {
        self.client.compositor.as_ref().unwrap().create_surface(&self.queue.handle(), ())
    }

    pub fn bind<I: Proxy + 'static>(&self, version: u32) -> I
    where
        Client: Dispatch<I, ()>,
    {
        let wanted = I::interface().name;
        let (name, _, has) = self.client.globals.iter().find(|(_, i, _)| i == wanted).unwrap_or_else(|| panic!("no {wanted}"));
        let registry = self.connection.display().get_registry(&self.queue.handle(), ());
        registry.bind(*name, version.min(*has), &self.queue.handle(), ())
    }

    pub fn offers(&self, interface: &str) -> bool {
        self.client.globals.iter().any(|(_, i, _)| i == interface)
    }

    /// A menu of `size`, its top left at `anchor` of the window: opened down
    /// and to the right of it, and moved as `adjust` allows.
    pub fn menu(&mut self, bridge: &mut Bridge, anchor: (i32, i32), size: (i32, i32), adjust: xdg_positioner::ConstraintAdjustment) -> Menu {
        let handle = self.queue.handle();
        let base = self.client.shell.as_ref().unwrap();
        let positioner = base.create_positioner(&handle, ());
        positioner.set_size(size.0, size.1);
        positioner.set_anchor_rect(anchor.0, anchor.1, 1, 1);
        positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
        positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
        positioner.set_constraint_adjustment(adjust);
        let surface = self.surface();
        let shell = base.get_xdg_surface(&surface, &handle, ());
        let popup = shell.get_popup(Some(&self.shell), &positioner, &handle, ());
        self.client.menu = None;
        self.client.menu_done = false;
        surface.commit();
        self.until(bridge, "the menu's place", |app, _| app.client.menu);
        Menu { surface, shell, popup }
    }

    /// What it was told since the last time this was asked.
    pub fn heard(&mut self) -> Vec<Told> {
        std::mem::take(&mut self.client.events)
    }
}

/// What the bridge has said, heard, and what the app says, sent.
pub fn turn(connection: &Connection, queue: &mut EventQueue<Client>, client: &mut Client) {
    let _ = connection.flush();
    if let Some(guard) = queue.prepare_read() {
        let mut fd = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(&guard.connection_fd()),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd over a descriptor held open here.
        if unsafe { libc::poll(&mut fd, 1, 0) } > 0 {
            // Read by nobody else, but what came may be half a message.
            let _ = guard.read();
        }
    }
    queue.dispatch_pending(client).unwrap();
    let _ = connection.flush();
}

type Handle = QueueHandle<Client>;

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(client: &mut Client, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, handle: &Handle) {
        let wl_registry::Event::Global { name, interface, version } = event else {
            return;
        };
        // Asked for again to bind something late: known already.
        if client.globals.iter().any(|(n, ..)| *n == name) {
            return;
        }
        match interface.as_str() {
            "wl_compositor" => client.compositor = Some(registry.bind(name, version.min(6), handle, ())),
            "wl_shm" => client.shm = Some(registry.bind(name, 1, handle, ())),
            "xdg_wm_base" => client.shell = Some(registry.bind(name, 3, handle, ())),
            "wl_output" => {
                registry.bind::<wl_output::WlOutput, _, _>(name, 2, handle, ());
            }
            "wl_seat" => {
                let seat: wl_seat::WlSeat = registry.bind(name, 5, handle, ());
                client.pointer = Some(seat.get_pointer(handle, ()));
                seat.get_keyboard(handle, ());
                client.seat = Some(seat);
            }
            _ => {}
        }
        client.globals.push((name, interface, version));
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(client: &mut Client, surface: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &Handle) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            client.configured += 1;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(client: &mut Client, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &Handle) {
        if let xdg_toplevel::Event::Configure { width, height, states } = event {
            let full = xdg_toplevel::State::Fullscreen as u32;
            client.full = states.chunks_exact(4).any(|one| u32::from_ne_bytes(one.try_into().unwrap()) == full);
            client.told = (width, height);
        } else if let xdg_toplevel::Event::Close = event {
            client.closes += 1;
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for Client {
    fn event(client: &mut Client, _: &xdg_popup::XdgPopup, event: xdg_popup::Event, _: &(), _: &Connection, _: &Handle) {
        match event {
            xdg_popup::Event::Configure { x, y, width, height } => client.menu = Some((x, y, width, height)),
            xdg_popup::Event::PopupDone => client.menu_done = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Client, shell: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &Handle) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Client {
    fn event(client: &mut Client, _: &wl_pointer::WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &Handle) {
        let told = match event {
            wl_pointer::Event::Enter { serial, surface, surface_x, surface_y } => {
                client.enter = serial;
                Told::Enter(surface.id().protocol_id(), surface_x, surface_y)
            }
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => Told::Motion(surface_x, surface_y),
            wl_pointer::Event::Leave { surface, .. } => Told::Leave(surface.id().protocol_id()),
            wl_pointer::Event::Button { serial, button, state, .. } => {
                client.serial = serial;
                Told::Button(button, state.into_result().unwrap() == wl_pointer::ButtonState::Pressed)
            }
            _ => return,
        };
        client.events.push(told);
    }
}

impl Dispatch<wl_touch::WlTouch, ()> for Client {
    fn event(client: &mut Client, _: &wl_touch::WlTouch, event: wl_touch::Event, _: &(), _: &Connection, _: &Handle) {
        let told = match event {
            wl_touch::Event::Down { serial, surface, x, y, .. } => {
                client.serial = serial;
                Told::Touched(surface.id().protocol_id(), x, y)
            }
            wl_touch::Event::Motion { x, y, .. } => Told::Drawn(x, y),
            wl_touch::Event::Up { .. } => Told::Lifted,
            wl_touch::Event::Cancel => Told::TouchGone,
            _ => return,
        };
        client.events.push(told);
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(client: &mut Client, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &Handle) {
        let told = match event {
            wl_keyboard::Event::Enter { serial, surface, .. } => {
                client.serial = serial;
                Told::Typing(surface.id().protocol_id())
            }
            wl_keyboard::Event::Leave { .. } => Told::Typed,
            wl_keyboard::Event::Key { serial, key, state, .. } => {
                client.serial = serial;
                Told::Key(key, state.into_result().unwrap() == wl_keyboard::KeyState::Pressed)
            }
            _ => return,
        };
        client.events.push(told);
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Client {
    fn event(client: &mut Client, _: &wl_output::WlOutput, event: wl_output::Event, _: &(), _: &Connection, _: &Handle) {
        match event {
            wl_output::Event::Scale { factor } => client.output_scale = factor,
            wl_output::Event::Mode { width, height, .. } => client.output_size = (width, height),
            _ => {}
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for Client {
    fn event(client: &mut Client, _: &wp_fractional_scale_v1::WpFractionalScaleV1, event: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &Handle) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            client.scale = Some(scale);
        }
    }
}

impl Dispatch<zxdg_exported_v1::ZxdgExportedV1, ()> for Client {
    fn event(client: &mut Client, _: &zxdg_exported_v1::ZxdgExportedV1, event: zxdg_exported_v1::Event, _: &(), _: &Connection, _: &Handle) {
        if let zxdg_exported_v1::Event::Handle { handle } = event {
            client.names.push(handle);
        }
    }
}

impl Dispatch<zxdg_imported_v1::ZxdgImportedV1, ()> for Client {
    fn event(client: &mut Client, _: &zxdg_imported_v1::ZxdgImportedV1, event: zxdg_imported_v1::Event, _: &(), _: &Connection, _: &Handle) {
        client.unnamed |= matches!(event, zxdg_imported_v1::Event::Destroyed);
    }
}

impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, ()> for Client {
    fn event(client: &mut Client, _: &zxdg_exported_v2::ZxdgExportedV2, event: zxdg_exported_v2::Event, _: &(), _: &Connection, _: &Handle) {
        if let zxdg_exported_v2::Event::Handle { handle } = event {
            client.names.push(handle);
        }
    }
}

impl Dispatch<zxdg_imported_v2::ZxdgImportedV2, ()> for Client {
    fn event(client: &mut Client, _: &zxdg_imported_v2::ZxdgImportedV2, event: zxdg_imported_v2::Event, _: &(), _: &Connection, _: &Handle) {
        client.unnamed |= matches!(event, zxdg_imported_v2::Event::Destroyed);
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for Client {
    fn event(client: &mut Client, _: &xdg_activation_token_v1::XdgActivationTokenV1, event: xdg_activation_token_v1::Event, _: &(), _: &Connection, _: &Handle) {
        if let xdg_activation_token_v1::Event::Done { token } = event {
            client.token = Some(token);
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for Client {
    fn event(client: &mut Client, _: &zwp_text_input_v3::ZwpTextInputV3, event: zwp_text_input_v3::Event, _: &(), _: &Connection, _: &Handle) {
        match event {
            zwp_text_input_v3::Event::Enter { .. } => client.field = true,
            zwp_text_input_v3::Event::Leave { .. } => client.field = false,
            zwp_text_input_v3::Event::CommitString { text } => client.put.extend(text),
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore zxdg_exporter_v1::ZxdgExporterV1);
delegate_noop!(Client: ignore zxdg_importer_v1::ZxdgImporterV1);
delegate_noop!(Client: ignore zxdg_exporter_v2::ZxdgExporterV2);
delegate_noop!(Client: ignore zxdg_importer_v2::ZxdgImporterV2);
delegate_noop!(Client: ignore xdg_activation_v1::XdgActivationV1);
delegate_noop!(Client: ignore zwp_text_input_manager_v3::ZwpTextInputManagerV3);
delegate_noop!(Client: ignore zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
delegate_noop!(Client: ignore zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
delegate_noop!(Client: ignore xdg_wm_dialog_v1::XdgWmDialogV1);
delegate_noop!(Client: ignore xdg_dialog_v1::XdgDialogV1);
delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore wl_region::WlRegion);
delegate_noop!(Client: ignore wl_subcompositor::WlSubcompositor);
delegate_noop!(Client: ignore wl_subsurface::WlSubsurface);
delegate_noop!(Client: ignore xdg_positioner::XdgPositioner);
delegate_noop!(Client: ignore wp_viewporter::WpViewporter);
delegate_noop!(Client: ignore wp_viewport::WpViewport);
delegate_noop!(Client: ignore wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);

//! Text copied in one app and pasted in another, between a Wayland app, an
//! X11 app and the rest of the system (#170).

mod x11;

use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use saule_ipc::Wire;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_keyboard,
    wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
};
use wayland_client::{delegate_noop, event_created_child, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use x11::{App, Bridge};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, PropMode, SelectionNotifyEvent, WindowClass};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

const UTF8: &str = "text/plain;charset=utf-8";

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    manager: Option<wl_data_device_manager::WlDataDeviceManager>,
    configured: bool,
    /// The serial of the keyboard coming, while it is here.
    keyboard: Option<u32>,
    offered: Option<wl_data_offer::WlDataOffer>,
}

/// A Wayland app with one window.
struct Wayland {
    connection: Connection,
    queue: EventQueue<Client>,
    client: Client,
    device: wl_data_device::WlDataDevice,
    id: i64,
}

impl Wayland {
    fn open(bridge: &mut Bridge) -> Wayland {
        let stream = UnixStream::connect(bridge.folder.join("wayland-0")).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue::<Client>();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut client = Client::default();
        bridge.until("the globals", |_| {
            turn(&connection, &mut queue, &mut client);
            (client.manager.is_some() && client.seat.is_some() && client.shell.is_some() && client.shm.is_some()
                && client.compositor.is_some())
            .then_some(())
        });
        let seat = client.seat.clone().unwrap();
        seat.get_keyboard(&handle, ());
        let device = client.manager.as_ref().unwrap().get_data_device(&seat, &handle, ());
        let before = bridge.desk.opened;
        let surface = client.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
        shell.get_toplevel(&handle, ()).set_title("Notes".into());
        surface.commit();
        bridge.until("the size", |_| {
            turn(&connection, &mut queue, &mut client);
            client.configured.then_some(())
        });
        // SAFETY: a plain system call; the descriptor is new and ours.
        let memory = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"window".as_ptr(), 0)) };
        let file = std::fs::File::from(memory);
        file.set_len(64 * 64 * 4).unwrap();
        let pool = client.shm.as_ref().unwrap().create_pool(file.as_fd(), 64 * 64 * 4, &handle, ());
        let buffer = pool.create_buffer(0, 64, 64, 64 * 4, wl_shm::Format::Argb8888, &handle, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        let id = bridge.until("the window", |bridge| {
            turn(&connection, &mut queue, &mut client);
            (bridge.desk.opened > before).then_some(bridge.desk.opened)
        });
        let mut app = Wayland { connection, queue, client, device, id };
        app.to_front(bridge, true);
        app
    }

    fn turn(&mut self) {
        turn(&self.connection, &mut self.queue, &mut self.client);
    }

    fn to_front(&mut self, bridge: &mut Bridge, front: bool) {
        bridge.say(self.id, "focus", vec![Wire::Bool(front)]);
        bridge.until("the keyboard", |_| {
            self.turn();
            (self.client.keyboard.is_some() == front).then_some(())
        });
    }

    fn copy(&mut self, text: &str) {
        let handle = self.queue.handle();
        let source = self.client.manager.as_ref().unwrap().create_data_source(&handle, text.to_string());
        for kind in [UTF8, "text/plain", "text/html"] {
            source.offer(kind.into());
        }
        self.device.set_selection(Some(&source), self.client.keyboard.unwrap());
        self.turn();
    }

    /// What it pastes: what is offered to it, read whole.
    fn paste(&mut self, bridge: &mut Bridge) -> String {
        let offer = bridge.until("something to paste", |_| {
            self.turn();
            self.client.offered.clone()
        });
        let mut ends = [0; 2];
        // SAFETY: a plain system call into an array of two; both are ours.
        let (mut read, write) = unsafe {
            assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC), 0);
            (std::fs::File::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
        };
        offer.receive(UTF8.into(), write.as_fd());
        self.turn();
        drop(write);
        let reading = std::thread::spawn(move || {
            let mut text = String::new();
            read.read_to_string(&mut text).unwrap();
            text
        });
        bridge.until("the pasted text", |_| {
            self.turn();
            reading.is_finished().then_some(())
        });
        reading.join().unwrap()
    }
}

/// What the bridge has said, heard, and what the app says, sent.
fn turn(connection: &Connection, queue: &mut EventQueue<Client>, client: &mut Client) {
    connection.flush().unwrap();
    if let Some(guard) = queue.prepare_read() {
        let mut fd = libc::pollfd {
            fd: std::os::fd::AsRawFd::as_raw_fd(&guard.connection_fd()),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one pollfd over a descriptor held open here.
        if unsafe { libc::poll(&mut fd, 1, 0) } > 0 {
            guard.read().unwrap();
        }
    }
    queue.dispatch_pending(client).unwrap();
    connection.flush().unwrap();
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(client: &mut Client, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, handle: &QueueHandle<Client>) {
        let wl_registry::Event::Global { name, interface, .. } = event else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => client.compositor = Some(registry.bind(name, 4, handle, ())),
            "wl_shm" => client.shm = Some(registry.bind(name, 1, handle, ())),
            "wl_seat" => client.seat = Some(registry.bind(name, 5, handle, ())),
            "xdg_wm_base" => client.shell = Some(registry.bind(name, 1, handle, ())),
            "wl_data_device_manager" => client.manager = Some(registry.bind(name, 3, handle, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(client: &mut Client, surface: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            client.configured = true;
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Client {
    fn event(client: &mut Client, _: &wl_keyboard::WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        match event {
            wl_keyboard::Event::Enter { serial, .. } => client.keyboard = Some(serial),
            wl_keyboard::Event::Leave { .. } => client.keyboard = None,
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, String> for Client {
    fn event(_: &mut Client, _: &wl_data_source::WlDataSource, event: wl_data_source::Event, text: &String, _: &Connection, _: &QueueHandle<Client>) {
        if let wl_data_source::Event::Send { fd, .. } = event {
            let text = text.clone();
            std::thread::spawn(move || std::fs::File::from(fd).write_all(text.as_bytes()));
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_device::WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let wl_data_device::Event::Selection { id } = event {
            client.offered = id;
        }
    }
    event_created_child!(Client, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Client, shell: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

delegate_noop!(Client: ignore wl_data_offer::WlDataOffer);
delegate_noop!(Client: ignore wl_buffer::WlBuffer);
delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_data_device_manager::WlDataDeviceManager);
delegate_noop!(Client: ignore wl_seat::WlSeat);
delegate_noop!(Client: ignore wl_shm::WlShm);
delegate_noop!(Client: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Client: ignore wl_surface::WlSurface);
delegate_noop!(Client: ignore xdg_toplevel::XdgToplevel);

fn atom(app: &App, name: &str) -> u32 {
    app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
}

/// The X11 app copies: the clipboard is its own (`x11_answers` gives it).
fn x11_copies(app: &App) {
    app.x.set_selection_owner(app.window, atom(app, "CLIPBOARD"), x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
}

fn x11_answers(app: &App, text: &str) {
    while let Ok(Some(event)) = app.x.poll_for_event() {
        let Event::SelectionRequest(asked) = event else {
            continue;
        };
        let (targets, utf8) = (atom(app, "TARGETS"), atom(app, "UTF8_STRING"));
        let mut property = asked.property;
        if asked.target == targets {
            app.x.change_property32(PropMode::REPLACE, asked.requestor, property, AtomEnum::ATOM, &[targets, utf8]).unwrap();
        } else if asked.target == utf8 {
            app.x.change_property8(PropMode::REPLACE, asked.requestor, property, utf8, text.as_bytes()).unwrap();
        } else {
            property = x11rb::NONE;
        }
        let answer = SelectionNotifyEvent {
            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: asked.time,
            requestor: asked.requestor,
            selection: asked.selection,
            target: asked.target,
            property,
        };
        app.x.send_event(false, asked.requestor, x11rb::protocol::xproto::EventMask::NO_EVENT, answer).unwrap();
        app.x.flush().unwrap();
    }
}

fn x11_pastes(bridge: &mut Bridge, app: &App) -> Option<String> {
    let own = app.x.generate_id().unwrap();
    app.x.create_window(0, own, app.window, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).unwrap();
    let (clipboard, utf8, here) = (atom(app, "CLIPBOARD"), atom(app, "UTF8_STRING"), atom(app, "PASTED"));
    app.x.convert_selection(own, clipboard, utf8, here, x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
    let came = bridge.until("an answer to the paste", |_| match app.x.poll_for_event() {
        Ok(Some(Event::SelectionNotify(e))) if e.requestor == own => Some(e.property != x11rb::NONE),
        _ => None,
    });
    let value = app.x.get_property(true, own, here, AtomEnum::ANY, 0, 1 << 20).unwrap().reply().unwrap().value;
    came.then(|| String::from_utf8(value).unwrap())
}

#[test]
fn each_copy_in_a_wayland_app_is_the_system_s() {
    let Some(mut bridge) = Bridge::start("copies", (1920, 1080)) else {
        return;
    };
    let mut app = Wayland::open(&mut bridge);
    // The first, the next, and one larger than a pipe holds.
    for text in ["first".to_string(), "second, žąsis".into(), "long ".repeat(60_000)] {
        app.copy(&text);
        bridge.until("the copied text", |bridge| {
            app.turn();
            (bridge.desk.clipboard == text).then_some(())
        });
    }
}

#[test]
fn text_from_the_system_is_pasted_in_a_wayland_app() {
    let Some(mut bridge) = Bridge::start("pastes", (1920, 1080)) else {
        return;
    };
    let long = "from Notes ".repeat(30_000);
    bridge.desk.clipboard = long.clone();
    let mut app = Wayland::open(&mut bridge);
    assert_eq!(app.paste(&mut bridge), long);
}

#[test]
fn copied_text_stays_when_its_app_has_quit() {
    let Some(mut bridge) = Bridge::start("stays", (1920, 1080)) else {
        return;
    };
    let mut first = Wayland::open(&mut bridge);
    first.copy("kept");
    bridge.until("the copied text", |bridge| {
        first.turn();
        (bridge.desk.clipboard == "kept").then_some(())
    });
    first.to_front(&mut bridge, false);
    drop(first);
    for _ in 0..20 {
        bridge.serve();
    }
    let mut second = Wayland::open(&mut bridge);
    assert_eq!(second.paste(&mut bridge), "kept");
}

#[test]
fn an_x11_app_copies_and_pastes_with_the_others() {
    let Some(mut bridge) = Bridge::start("x11", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    wayland.copy("from Wayland");
    bridge.until("the copied text", |bridge| {
        wayland.turn();
        (bridge.desk.clipboard == "from Wayland").then_some(())
    });
    wayland.to_front(&mut bridge, false);
    let (app, id) = App::open(&mut bridge, (640, 400));
    for _ in 0..20 {
        bridge.serve();
    }
    assert_eq!(x11_pastes(&mut bridge, &app).as_deref(), Some("from Wayland"));

    x11_copies(&app);
    bridge.until("the copied text", |bridge| {
        x11_answers(&app, "from X11");
        (bridge.desk.clipboard == "from X11").then_some(())
    });
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    wayland.to_front(&mut bridge, true);
    assert_eq!(wayland.paste(&mut bridge), "from X11");
}

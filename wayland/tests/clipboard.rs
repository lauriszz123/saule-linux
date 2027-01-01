//! Text, pictures and files copied in one app and pasted in another, between a Wayland app, an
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
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1, ext_data_control_manager_v1, ext_data_control_offer_v1, ext_data_control_source_v1,
};
use wayland_protocols::wp::primary_selection::zv1::client::{
    zwp_primary_selection_device_manager_v1, zwp_primary_selection_device_v1, zwp_primary_selection_offer_v1,
    zwp_primary_selection_source_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use x11::{App, Bridge};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask, PropMode, SelectionNotifyEvent, WindowClass,
};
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
    /// What it is offered as.
    types: Vec<String>,
    marks: Option<zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1>,
    marked: Option<zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1>,
    control: Option<ext_data_control_manager_v1::ExtDataControlManagerV1>,
}

/// What is copied, as each type it is had as.
type Copy = Vec<(&'static str, Vec<u8>)>;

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
        self.copy_as(vec![(UTF8, text.into()), ("text/plain", text.into())]);
    }

    fn copy_as(&mut self, copy: Copy) {
        let handle = self.queue.handle();
        let source = self.client.manager.as_ref().unwrap().create_data_source(&handle, copy.clone());
        for (kind, _) in copy {
            source.offer(kind.into());
        }
        self.device.set_selection(Some(&source), self.client.keyboard.unwrap());
        self.turn();
    }

    /// What it pastes: what is offered to it, read whole.
    fn paste(&mut self, bridge: &mut Bridge) -> String {
        String::from_utf8(self.paste_as(bridge, UTF8)).unwrap()
    }

    fn paste_as(&mut self, bridge: &mut Bridge, kind: &str) -> Vec<u8> {
        let offer = bridge.until("something to paste", |_| {
            self.turn();
            self.client.offered.clone()
        });
        self.receive(bridge, |write| offer.receive(kind.into(), write))
    }

    /// What is written to the end of a pipe `asked` gives away.
    fn receive(&mut self, bridge: &mut Bridge, asked: impl FnOnce(std::os::fd::BorrowedFd)) -> Vec<u8> {
        let mut ends = [0; 2];
        // SAFETY: a plain system call into an array of two; both are ours.
        let (mut read, write) = unsafe {
            assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC), 0);
            (std::fs::File::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
        };
        asked(write.as_fd());
        self.turn();
        drop(write);
        let reading = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            read.read_to_end(&mut bytes).unwrap();
            bytes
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
            "zwp_primary_selection_device_manager_v1" => client.marks = Some(registry.bind(name, 1, handle, ())),
            "ext_data_control_manager_v1" => client.control = Some(registry.bind(name, 1, handle, ())),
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

/// `copy` as `kind`, written to who pastes it.
fn send(copy: &Copy, kind: &str, fd: OwnedFd) {
    let bytes = copy.iter().find(|(k, _)| *k == kind).map(|(_, bytes)| bytes.clone()).unwrap_or_default();
    std::thread::spawn(move || std::fs::File::from(fd).write_all(&bytes));
}

impl Dispatch<wl_data_source::WlDataSource, Copy> for Client {
    fn event(_: &mut Client, _: &wl_data_source::WlDataSource, event: wl_data_source::Event, copy: &Copy, _: &Connection, _: &QueueHandle<Client>) {
        if let wl_data_source::Event::Send { fd, mime_type } = event {
            send(copy, &mime_type, fd);
        }
    }
}

impl Dispatch<zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1, Copy> for Client {
    fn event(_: &mut Client, _: &zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1, event: zwp_primary_selection_source_v1::Event, copy: &Copy, _: &Connection, _: &QueueHandle<Client>) {
        if let zwp_primary_selection_source_v1::Event::Send { fd, mime_type } = event {
            send(copy, &mime_type, fd);
        }
    }
}

impl Dispatch<zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, ()> for Client {
    fn event(client: &mut Client, _: &zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, event: zwp_primary_selection_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let zwp_primary_selection_device_v1::Event::Selection { id } = event {
            client.marked = id;
        }
    }
    event_created_child!(Client, zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1, [
        zwp_primary_selection_device_v1::EVT_DATA_OFFER_OPCODE => (zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1, ()),
    ]);
}

impl Dispatch<ext_data_control_source_v1::ExtDataControlSourceV1, Copy> for Client {
    fn event(_: &mut Client, _: &ext_data_control_source_v1::ExtDataControlSourceV1, event: ext_data_control_source_v1::Event, copy: &Copy, _: &Connection, _: &QueueHandle<Client>) {
        if let ext_data_control_source_v1::Event::Send { fd, mime_type } = event {
            send(copy, &mime_type, fd);
        }
    }
}

impl Dispatch<ext_data_control_device_v1::ExtDataControlDeviceV1, ()> for Client {
    fn event(_: &mut Client, _: &ext_data_control_device_v1::ExtDataControlDeviceV1, _: ext_data_control_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {}
    event_created_child!(Client, ext_data_control_device_v1::ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ext_data_control_offer_v1::ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_offer::WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            client.types.push(mime_type);
        }
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_device::WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        match event {
            wl_data_device::Event::DataOffer { .. } => client.types.clear(),
            wl_data_device::Event::Selection { id } => client.offered = id,
            _ => {}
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

delegate_noop!(Client: ignore zwp_primary_selection_device_manager_v1::ZwpPrimarySelectionDeviceManagerV1);
delegate_noop!(Client: ignore zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1);
delegate_noop!(Client: ignore ext_data_control_manager_v1::ExtDataControlManagerV1);
delegate_noop!(Client: ignore ext_data_control_offer_v1::ExtDataControlOfferV1);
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
    x11_has(app, "CLIPBOARD");
}

fn x11_has(app: &App, selection: &str) {
    app.x.set_selection_owner(app.window, atom(app, selection), x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
}

fn x11_answers(app: &App, text: &str) {
    x11_gives(app, "UTF8_STRING", text.as_bytes(), &mut None);
}

/// What is left to give of a copy too large for one answer, and where.
type Rest = Option<(u32, u32, Vec<u8>)>;

/// A copy had as `kind` given to who asks: what is large in parts, each
/// once the one before was taken, as toolkits do.
fn x11_gives(app: &App, kind: &str, bytes: &[u8], rest: &mut Rest) {
    const PART: usize = 200_000;
    while let Ok(Some(event)) = app.x.poll_for_event() {
        if let (Event::PropertyNotify(e), Some((window, property, left))) = (&event, rest.as_mut()) {
            if e.window == *window && e.atom == *property && e.state == x11rb::protocol::xproto::Property::DELETE {
                let part: Vec<u8> = left.drain(..left.len().min(PART)).collect();
                app.x.change_property8(PropMode::REPLACE, *window, *property, atom(app, kind), &part).unwrap();
                app.x.flush().unwrap();
                if part.is_empty() {
                    *rest = None;
                }
            }
            continue;
        }
        let Event::SelectionRequest(asked) = event else {
            continue;
        };
        let (targets, had) = (atom(app, "TARGETS"), atom(app, kind));
        let mut property = asked.property;
        if asked.target == targets {
            app.x.change_property32(PropMode::REPLACE, asked.requestor, property, AtomEnum::ATOM, &[targets, had]).unwrap();
        } else if asked.target == had && bytes.len() > PART {
            let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
            app.x.change_window_attributes(asked.requestor, &watch).unwrap();
            let size = [bytes.len() as u32];
            app.x.change_property32(PropMode::REPLACE, asked.requestor, property, atom(app, "INCR"), &size).unwrap();
            *rest = Some((asked.requestor, property, bytes.to_vec()));
        } else if asked.target == had {
            app.x.change_property8(PropMode::REPLACE, asked.requestor, property, had, bytes).unwrap();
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
    let bytes = x11_pastes_as(bridge, app, "CLIPBOARD", "UTF8_STRING", || ())?;
    Some(String::from_utf8(bytes).unwrap())
}

/// `turn` lets the app that has it answer.
fn x11_pastes_as(bridge: &mut Bridge, app: &App, selection: &str, kind: &str, mut turn: impl FnMut()) -> Option<Vec<u8>> {
    // Only the app with the keyboard may paste.
    bridge.until("the keyboard", |_| (app.x.get_input_focus().unwrap().reply().unwrap().focus == app.window).then_some(()));
    let own = app.x.generate_id().unwrap();
    app.x.create_window(0, own, app.window, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).unwrap();
    let (clipboard, kind, here) = (atom(app, selection), atom(app, kind), atom(app, "PASTED"));
    app.x.convert_selection(own, clipboard, kind, here, x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
    let came = bridge.until("an answer to the paste", |_| {
        turn();
        match app.x.poll_for_event() {
            Ok(Some(Event::SelectionNotify(e))) if e.requestor == own => Some(e.property != x11rb::NONE),
            _ => None,
        }
    });
    let value = app.x.get_property(true, own, here, AtomEnum::ANY, 0, 1 << 20).unwrap().reply().unwrap().value;
    came.then_some(value)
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

#[test]
fn files_copied_in_an_app_are_the_system_s_and_back() {
    let Some(mut bridge) = Bridge::start("files", (1920, 1080)) else {
        return;
    };
    let mut app = Wayland::open(&mut bridge);
    let folder = bridge.folder.clone();
    let (one, two) = (folder.join("a b.txt"), folder.join("c.txt"));
    std::fs::write(&one, "").unwrap();
    std::fs::write(&two, "").unwrap();
    let paths = format!("{}\n{}", one.display(), two.display());
    let links = format!("file://{0}/a%20b.txt\r\nfile://{0}/c.txt\r\n", folder.display());
    app.copy_as(vec![("text/uri-list", links.clone().into()), (UTF8, b"two files".to_vec())]);
    bridge.until("the files", |bridge| {
        app.turn();
        (bridge.desk.clipboard == paths).then_some(())
    });
    let said = bridge.until("the history told", |bridge| bridge.desk.copies.pop());
    assert_eq!(said[..4], ["copied", "files", "", &paths]);

    // From Files, into the app.
    bridge.desk.clipboard = two.display().to_string();
    app.to_front(&mut bridge, false);
    app.to_front(&mut bridge, true);
    let link = format!("file://{}/c.txt", folder.display());
    assert_eq!(String::from_utf8(app.paste_as(&mut bridge, "text/uri-list")).unwrap(), format!("{link}\r\n"));
    assert_eq!(String::from_utf8(app.paste_as(&mut bridge, "x-special/gnome-copied-files")).unwrap(), format!("copy\n{link}"));
    // And words are no files.
    bridge.desk.clipboard = "/nowhere/at all".into();
    app.to_front(&mut bridge, false);
    app.to_front(&mut bridge, true);
    assert_eq!(app.paste(&mut bridge), "/nowhere/at all");
    assert!(!app.client.types.iter().any(|kind| kind == "text/uri-list"));
}

#[test]
fn a_picture_goes_to_the_history_and_comes_back_from_it() {
    let Some(mut bridge) = Bridge::start("history", (1920, 1080)) else {
        return;
    };
    let mut app = Wayland::open(&mut bridge);
    let png = [b"\x89PNG\r\n\x1a\n".to_vec(), picture()].concat();
    app.copy_as(vec![("text/html", b"<img>".to_vec()), ("image/png", png.clone())]);
    let said = bridge.until("the history told", |bridge| {
        app.turn();
        bridge.desk.copies.pop()
    });
    assert_eq!(said[..2], ["copied", "picture"]);
    assert!(std::fs::read(&said[2]).unwrap() == png);

    app.copy("words");
    bridge.until("the copied text", |bridge| {
        app.turn();
        (bridge.desk.clipboard == "words").then_some(())
    });
    // Chosen there: the text is gone from the clipboard.
    bridge.desk.chosen = said[2].clone();
    bridge.desk.clipboard.clear();
    app.to_front(&mut bridge, false);
    app.to_front(&mut bridge, true);
    bridge.until("the picture offered", |_| {
        app.turn();
        (app.client.types == ["image/png"]).then_some(())
    });
    assert!(app.paste_as(&mut bridge, "image/png") == png);
}

#[test]
fn a_password_is_said_to_be_one() {
    let Some(mut bridge) = Bridge::start("secret", (1920, 1080)) else {
        return;
    };
    let mut app = Wayland::open(&mut bridge);
    app.copy_as(vec![(UTF8, b"hunter2".to_vec()), ("x-kde-passwordManagerHint", b"secret".to_vec())]);
    bridge.until("the copied text", |bridge| {
        app.turn();
        (bridge.desk.clipboard == "hunter2").then_some(())
    });
    assert_eq!(bridge.until("it said", |bridge| bridge.desk.copies.pop()), ["copiedSecret", "hunter2"]);
}

/// A picture no property or pipe holds whole.
fn picture() -> Vec<u8> {
    (0..900_000u32).map(|i| (i * 7 % 251) as u8).collect()
}

#[test]
fn a_picture_copied_in_a_wayland_app_is_pasted_in_an_x11_one() {
    let Some(mut bridge) = Bridge::start("picture", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    wayland.copy("before");
    bridge.until("the copied text", |bridge| {
        wayland.turn();
        (bridge.desk.clipboard == "before").then_some(())
    });
    let bytes = vec![7; 60_000];
    wayland.copy_as(vec![("image/png", bytes.clone())]);
    // The rest of the system has no picture to paste, and not what was
    // copied before.
    bridge.until("the text gone", |bridge| {
        wayland.turn();
        bridge.desk.clipboard.is_empty().then_some(())
    });
    wayland.to_front(&mut bridge, false);
    let (app, _) = App::open(&mut bridge, (640, 400));
    let pasted = x11_pastes_as(&mut bridge, &app, "CLIPBOARD", "image/png", || wayland.turn());
    assert!(pasted == Some(bytes), "another picture: {:?}", pasted.map(|p| p.len()));
}

#[test]
fn a_picture_copied_in_an_x11_app_is_pasted_in_a_wayland_one() {
    let Some(mut bridge) = Bridge::start("picture-x11", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    wayland.to_front(&mut bridge, false);
    let (app, id) = App::open(&mut bridge, (640, 400));
    x11_copies(&app);
    let (bytes, mut rest) = (picture(), None);
    for _ in 0..30 {
        bridge.serve();
        x11_gives(&app, "image/png", &bytes, &mut rest);
    }
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    wayland.to_front(&mut bridge, true);
    bridge.until("the picture offered", |_| {
        wayland.turn();
        wayland.client.types.iter().any(|t| t == "image/png").then_some(())
    });
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let giving = std::thread::spawn({
        let (stop, bytes) = (stop.clone(), bytes.clone());
        move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                x11_gives(&app, "image/png", &bytes, &mut rest);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    });
    let pasted = wayland.paste_as(&mut bridge, "image/png");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    giving.join().unwrap();
    assert!(pasted == bytes, "another picture, of {} bytes", pasted.len());
}

#[test]
fn a_page_keeps_its_formatting_and_its_text() {
    let Some(mut bridge) = Bridge::start("page", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    wayland.copy_as(vec![(UTF8, b"bold".to_vec()), ("text/html", b"<b>bold</b>".to_vec())]);
    bridge.until("the copied text", |bridge| {
        wayland.turn();
        (bridge.desk.clipboard == "bold").then_some(())
    });
    wayland.to_front(&mut bridge, false);
    let (app, _) = App::open(&mut bridge, (640, 400));
    let page = x11_pastes_as(&mut bridge, &app, "CLIPBOARD", "text/html", || wayland.turn());
    assert_eq!(page.as_deref(), Some(b"<b>bold</b>".as_slice()));
    assert_eq!(x11_pastes(&mut bridge, &app).as_deref(), Some("bold"));
}

#[test]
fn what_is_marked_is_pasted_with_the_middle_button() {
    let Some(mut bridge) = Bridge::start("marked", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    let handle = wayland.queue.handle();
    let manager = wayland.client.marks.clone().expect("a clipboard for what is marked");
    let device = manager.get_device(wayland.client.seat.as_ref().unwrap(), &handle, ());
    let source = manager.create_source(&handle, vec![(UTF8, b"marked".to_vec())]);
    source.offer(UTF8.into());
    device.set_selection(Some(&source), wayland.client.keyboard.unwrap());
    wayland.turn();
    wayland.to_front(&mut bridge, false);
    let (app, id) = App::open(&mut bridge, (640, 400));
    let pasted = x11_pastes_as(&mut bridge, &app, "PRIMARY", "UTF8_STRING", || wayland.turn());
    assert_eq!(pasted.as_deref(), Some(b"marked".as_slice()));

    x11_has(&app, "PRIMARY");
    for _ in 0..30 {
        bridge.serve();
        x11_answers(&app, "marked in X11");
    }
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    wayland.to_front(&mut bridge, true);
    let offer = bridge.until("something marked", |_| {
        wayland.turn();
        wayland.client.marked.clone()
    });
    let giving = std::thread::spawn(move || {
        for _ in 0..500 {
            x11_answers(&app, "marked in X11");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    });
    assert_eq!(wayland.receive(&mut bridge, |write| offer.receive(UTF8.into(), write)), b"marked in X11");
    giving.join().unwrap();
    // The clipboard is another.
    assert_eq!(bridge.desk.clipboard, "");
}

#[test]
fn a_program_with_no_window_copies() {
    let Some(mut bridge) = Bridge::start("windowless", (1920, 1080)) else {
        return;
    };
    let mut wayland = Wayland::open(&mut bridge);
    wayland.to_front(&mut bridge, false);
    let handle = wayland.queue.handle();
    let manager = wayland.client.control.clone().expect("a way to the clipboard for one with no window");
    let device = manager.get_data_device(wayland.client.seat.as_ref().unwrap(), &handle, ());
    let source = manager.create_data_source(&handle, vec![(UTF8, b"yanked".to_vec())]);
    source.offer(UTF8.into());
    device.set_selection(Some(&source));
    bridge.until("the copied text", |bridge| {
        wayland.turn();
        (bridge.desk.clipboard == "yanked").then_some(())
    });
}

/// Put there by a command, or chosen in the history, while the window goes
/// on having the keyboard.
#[test]
fn what_was_copied_since_is_there_as_a_key_pastes() {
    let Some(mut bridge) = Bridge::start("since", (1920, 1080)) else {
        return;
    };
    bridge.desk.clipboard = "before".into();
    let mut app = Wayland::open(&mut bridge);
    assert_eq!(app.paste(&mut bridge), "before");
    let id = app.id;
    for (text, with, key) in [("Command", "lgui", "v"), ("Ctrl", "lctrl", "v"), ("Shift", "lshift", "insert")] {
        bridge.desk.clipboard = text.into();
        let mut press = |key: &str, down| bridge.say(id, "key", vec![Wire::Str(key.into()), Wire::Bool(down), Wire::Bool(false), Wire::Bool(false), Wire::Bool(false)]);
        press(with, true);
        press(key, true);
        press(key, false);
        press(with, false);
        for _ in 0..20 {
            bridge.serve();
            app.turn();
        }
        assert_eq!(app.paste(&mut bridge), text);
    }
}

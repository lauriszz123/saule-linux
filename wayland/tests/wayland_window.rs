//! What a Wayland app says of its window before it is shown, kept: a window
//! of one size (a dialog's) is opened at that size, not at the window
//! manager's with the app's picture in its corner.

mod x11;

use std::os::unix::net::UnixStream;

use saule_ipc::Wire;
use wayland_client::protocol::{wl_compositor, wl_registry, wl_surface};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use x11::Bridge;

#[derive(Default)]
struct Client {
    compositor: Option<wl_compositor::WlCompositor>,
    shell: Option<xdg_wm_base::XdgWmBase>,
    /// The size told last, and how many times one was.
    told: (i32, i32),
    configured: u32,
}

/// A Wayland app with one window.
struct App {
    connection: Connection,
    queue: EventQueue<Client>,
    client: Client,
    surface: wl_surface::WlSurface,
    toplevel: xdg_toplevel::XdgToplevel,
}

impl App {
    /// Its window made and named, and nothing committed yet.
    fn made(bridge: &mut Bridge) -> App {
        let stream = UnixStream::connect(bridge.folder.join("wayland-0")).unwrap();
        let connection = Connection::from_socket(stream).unwrap();
        let mut queue = connection.new_event_queue::<Client>();
        let handle = queue.handle();
        connection.display().get_registry(&handle, ());
        let mut client = Client::default();
        bridge.until("the globals", |_| {
            turn(&connection, &mut queue, &mut client);
            (client.shell.is_some() && client.compositor.is_some()).then_some(())
        });
        let surface = client.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
        let toplevel = shell.get_toplevel(&handle, ());
        toplevel.set_title("Approve".into());
        App { connection, queue, client, surface, toplevel }
    }

    fn fix(&self, size: (i32, i32)) {
        self.toplevel.set_min_size(size.0, size.1);
        self.toplevel.set_max_size(size.0, size.1);
    }

    fn turn(&mut self) {
        turn(&self.connection, &mut self.queue, &mut self.client);
    }

    /// Committed, until the window manager has `count` windows opened.
    fn commit(&mut self, bridge: &mut Bridge, count: i64) -> i64 {
        self.surface.commit();
        bridge.until("the window", |bridge| {
            self.turn();
            (bridge.desk.opened >= count).then_some(bridge.desk.opened)
        })
    }

    /// Served for a moment, with nothing in particular to come.
    fn rest(&mut self, bridge: &mut Bridge) {
        for _ in 0..20 {
            bridge.serve();
            self.turn();
        }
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

#[test]
fn a_window_of_a_fixed_size_is_opened_at_it() {
    let Some(mut bridge) = Bridge::start("wayland-fixed", (1920, 1080)) else {
        return;
    };
    bridge.desk.scale = 1.25;
    let mut app = App::made(&mut bridge);
    app.fix((480, 640));
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.opened, 0, "opened before the app said what it is");
    let id = app.commit(&mut bridge, 1);
    let shown = &bridge.desk.windows[&id];
    assert!(!shown.resizable);
    // In points, which are what the app counts in.
    assert_eq!(shown.size, (480, 640));
    bridge.until("its size", |_| {
        app.turn();
        (app.client.told == (480, 640)).then_some(())
    });
    bridge.say(id, "configure", vec![Wire::Int(600), Wire::Int(800)]);
    app.rest(&mut bridge);
    assert_eq!((app.client.told, bridge.desk.opened), ((480, 640), 1));
}

#[test]
fn any_other_window_takes_the_window_managers_size() {
    let Some(mut bridge) = Bridge::start("wayland-free", (1920, 1080)) else {
        return;
    };
    let mut app = App::made(&mut bridge);
    app.toplevel.set_min_size(300, 200);
    let id = app.commit(&mut bridge, 1);
    assert!(bridge.desk.windows[&id].resizable);
    bridge.say(id, "configure", vec![Wire::Int(1000), Wire::Int(700)]);
    bridge.until("its size", |_| {
        app.turn();
        (app.client.told == (1000, 700)).then_some(())
    });
}

#[test]
fn a_size_fixed_once_the_window_is_open_is_kept_too() {
    let Some(mut bridge) = Bridge::start("wayland-later", (1920, 1080)) else {
        return;
    };
    let mut app = App::made(&mut bridge);
    let first = app.commit(&mut bridge, 1);
    bridge.say(first, "configure", vec![Wire::Int(1000), Wire::Int(700)]);
    bridge.until("its size", |_| {
        app.turn();
        (app.client.told == (1000, 700)).then_some(())
    });
    app.fix((480, 640));
    let second = app.commit(&mut bridge, 2);
    let shown = &bridge.desk.windows[&second];
    assert_eq!((shown.size, shown.resizable), ((480, 640), false));
    app.rest(&mut bridge);
    assert!(!bridge.desk.windows.contains_key(&first), "the window before is still there");
    assert_eq!(app.client.told, (480, 640));

    // Said again, or a commit more, it stays the one it is.
    app.fix((480, 640));
    app.commit(&mut bridge, 2);
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.opened, 2);

    // And one whose size is no longer fixed may be resized.
    app.toplevel.set_max_size(0, 0);
    let third = app.commit(&mut bridge, 3);
    assert!(bridge.desk.windows[&third].resizable);
}

#[test]
fn a_size_fixed_for_a_moment_and_not_drawn_is_let_go_by() {
    let Some(mut bridge) = Bridge::start("wayland-moment", (1920, 1080)) else {
        return;
    };
    let mut app = App::made(&mut bridge);
    app.fix((480, 640));
    app.commit(&mut bridge, 1);
    app.rest(&mut bridge);
    // GTK 3, its shadow counted in; and right again.
    app.fix((520, 680));
    app.surface.commit();
    app.rest(&mut bridge);
    app.fix((480, 640));
    app.surface.commit();
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.opened, 1);
    // One that stays is taken in the end.
    app.fix((500, 660));
    app.commit(&mut bridge, 2);
}

#[test]
fn a_window_that_fixes_the_size_it_has_stays_as_it_is() {
    let Some(mut bridge) = Bridge::start("wayland-same", (1920, 1080)) else {
        return;
    };
    let mut app = App::made(&mut bridge);
    let id = app.commit(&mut bridge, 1);
    bridge.say(id, "configure", vec![Wire::Int(1000), Wire::Int(700)]);
    bridge.until("its size", |_| {
        app.turn();
        (app.client.told == (1000, 700)).then_some(())
    });
    app.fix((1000, 700));
    app.surface.commit();
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.opened, 1);
}

impl Dispatch<wl_registry::WlRegistry, ()> for Client {
    fn event(client: &mut Client, registry: &wl_registry::WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, handle: &QueueHandle<Client>) {
        let wl_registry::Event::Global { name, interface, .. } = event else {
            return;
        };
        match interface.as_str() {
            "wl_compositor" => client.compositor = Some(registry.bind(name, 4, handle, ())),
            "xdg_wm_base" => client.shell = Some(registry.bind(name, 1, handle, ())),
            _ => {}
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Client {
    fn event(client: &mut Client, surface: &xdg_surface::XdgSurface, event: xdg_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            client.configured += 1;
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Client {
    fn event(client: &mut Client, _: &xdg_toplevel::XdgToplevel, event: xdg_toplevel::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let xdg_toplevel::Event::Configure { width, height, .. } = event {
            client.told = (width, height);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Client {
    fn event(_: &mut Client, shell: &xdg_wm_base::XdgWmBase, event: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

delegate_noop!(Client: ignore wl_compositor::WlCompositor);
delegate_noop!(Client: ignore wl_surface::WlSurface);

//! Files let go on a Flathub app, or pasted in one, that may not read where
//! they are: it is given them by the document portal.

mod x11;
#[allow(dead_code)]
#[path = "../src/body.rs"]
mod body;
#[allow(dead_code)]
#[path = "../src/apart.rs"]
mod apart;
#[allow(dead_code)]
#[path = "../src/media.rs"]
mod media;

use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};

use body::Body;
use media::{Bus, Value};
use saule_ipc::Wire;
use x11::{App, Bridge};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

const PORTAL: &str = "org.freedesktop.portal.Documents";
const LIST: &str = "text/uri-list";

/// The portal: what it is asked comes by `heard`. The app may read what is
/// in /usr already.
fn portal(address: &str, heard: Sender<(String, Vec<Value>)>) {
    // SAFETY: the only one that reads it is started after.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
    Bus::soon().unwrap();
    let mut bus = Bus::with_files().unwrap();
    bus.own(PORTAL).unwrap();
    heard.send(("there".into(), Vec::new())).unwrap();
    loop {
        let message = match bus.read() {
            Ok(message) if message.kind == 1 => message,
            Ok(_) => continue,
            // Nothing for as long as it waits.
            Err(e) if e.ends_with("(os error 11)") => continue,
            Err(_) => return,
        };
        let said = match (message.member.as_str(), message.body.first()) {
            ("AddFull", Some(Value::List(files))) => {
                let numbers: Vec<String> = (0..files.len()).map(|i| format!("d{i}")).collect();
                Body::default()
                    .strings(numbers.iter().map(String::as_str))
                    .with("a{sv}", |out| body::array(out, 8, |_| {}))
            }
            _ => Body::default(),
        };
        let _ = heard.send((message.member.clone(), message.body.clone()));
        bus.reply(&message, &said.signature, &said.bytes).unwrap();
    }
}

/// A process of another root folder, where Flatpak says which app it is,
/// that has made the connection to `display`: as an app in its sandbox has.
struct Sandbox(i32);

impl Sandbox {
    fn open(display: &str, root: &Path) -> (Sandbox, UnixStream) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(".flatpak-info"), "[Application]\nname=org.test.Viewer\n").unwrap();
        let folder = std::ffi::CString::new(root.as_os_str().as_bytes()).unwrap();
        let path = format!("/tmp/.X11-unix/X{}", display.trim_start_matches(':'));
        // SAFETY: an address is plain bytes; the child calls nothing but the
        // system, and never returns.
        unsafe {
            let socket = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0);
            let mut address: libc::sockaddr_un = std::mem::zeroed();
            address.sun_family = libc::AF_UNIX as _;
            for (to, from) in address.sun_path.iter_mut().zip(path.bytes()) {
                *to = from as _;
            }
            let (mut ends, long) = ([0; 2], std::mem::size_of::<libc::sockaddr_un>() as u32);
            assert_eq!(libc::pipe(ends.as_mut_ptr()), 0);
            let child = libc::fork();
            if child == 0 {
                let mut done = u8::from(libc::connect(socket, (&raw const address).cast(), long) == 0);
                if libc::chroot(folder.as_ptr()) != 0 {
                    done &= u8::from(libc::unshare(libc::CLONE_NEWUSER) == 0 && libc::chroot(folder.as_ptr()) == 0);
                }
                libc::write(ends[1], (&raw const done).cast(), 1);
                loop {
                    libc::pause();
                }
            }
            let mut done = 0u8;
            libc::read(ends[0], (&raw mut done).cast(), 1);
            ends.iter().for_each(|end| drop(OwnedFd::from_raw_fd(*end)));
            assert_eq!(done, 1, "no sandbox to be had here");
            (Sandbox(child), UnixStream::from_raw_fd(socket))
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        // SAFETY: a child of this test's own, not waited for yet.
        unsafe {
            libc::kill(self.0, libc::SIGKILL);
            libc::waitpid(self.0, std::ptr::null_mut(), 0);
        }
    }
}

/// A window of the app in the sandbox.
fn viewer(bridge: &mut Bridge) -> (App, i64, Sandbox) {
    let root = bridge.folder.join("sandbox");
    let (sandbox, stream) = Sandbox::open(&bridge.display, &root);
    let (stream, _) = DefaultStream::from_unix_stream(stream).unwrap();
    let x = RustConnection::connect_to_stream(stream, 0).unwrap();
    let root = x.setup().roots[0].root;
    let window = x.generate_id().unwrap();
    let before = bridge.desk.opened;
    let look = CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY);
    x.create_window(0, window, root, 0, 0, 400, 300, 0, WindowClass::INPUT_OUTPUT, 0, &look).unwrap();
    let app = App { x, window, root };
    app.x.change_property32(PropMode::REPLACE, window, atom(&app, "XdndAware"), AtomEnum::ATOM, &[5]).unwrap();
    app.x.map_window(window).unwrap();
    app.x.flush().unwrap();
    let id = bridge.until("the window", |bridge| (bridge.desk.opened > before).then_some(bridge.desk.opened));
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    (app, id, sandbox)
}

fn atom(app: &App, name: &str) -> u32 {
    app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
}

/// What `selection` is as `kind`.
fn has(bridge: &mut Bridge, app: &App, selection: &str, kind: &str) -> String {
    let own = app.x.generate_id().unwrap();
    app.x.create_window(0, own, app.root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
    app.x.convert_selection(own, atom(app, selection), atom(app, kind), atom(app, "HAS"), x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
    bridge.until("an answer", |_| {
        matches!(app.x.poll_for_event().unwrap(), Some(Event::SelectionNotify(e)) if e.property != x11rb::NONE).then_some(())
    });
    let value = app.x.get_property(true, own, atom(app, "HAS"), AtomEnum::ANY, 0, 1000).unwrap().reply().unwrap().value;
    String::from_utf8(value).unwrap()
}

fn asked(bridge: &mut Bridge, heard: &Receiver<(String, Vec<Value>)>) -> (String, Vec<Value>) {
    bridge.until("the portal asked", |_| heard.try_recv().ok())
}

#[test]
fn an_app_in_a_sandbox_is_given_files_it_may_open() {
    let Some(mut bridge) = Bridge::start("documents", (1920, 1080)) else {
        return;
    };
    let (send, heard) = channel();
    let address = format!("unix:path={}/bus", bridge.folder.display());
    std::thread::spawn(move || portal(&address, send));
    assert_eq!(asked(&mut bridge, &heard).0, "there");
    let (app, id, _sandbox) = viewer(&mut bridge);
    let file = bridge.folder.join("A b.txt").display().to_string();
    std::fs::write(&file, "words").unwrap();
    let text = |text: &str| Value::Str(text.into());
    let may = Value::List(vec![text("read"), text("write")]);

    // Carried over it: told of, and not yet to be opened.
    let wire = |text: &str| Wire::Str(text.into());
    let place = || [Wire::Float(40.0), Wire::Float(50.0)];
    let [x, y] = place();
    bridge.tell("dragEntered", vec![Wire::Int(id), Wire::List(vec![wire(&file)]), x, y, wire("")]);
    let from = bridge.until("the files", |_| match app.x.poll_for_event().unwrap() {
        Some(Event::ClientMessage(e)) if e.type_ == atom(&app, "XdndPosition") => Some(e.data.as_data32()[0]),
        _ => None,
    });
    assert_eq!(has(&mut bridge, &app, "XdndSelection", LIST), "file:///run/flatpak/doc/d0/A%20b.txt\r\n");
    let (what, with) = asked(&mut bridge, &heard);
    assert_eq!((what.as_str(), &with[2], &with[3]), ("AddFull", &text("org.test.Viewer"), &Value::List(Vec::new())));
    assert!(heard.try_recv().is_err());

    // Let go: now it may.
    let status = [app.window, 1, 0, 0, atom(&app, "XdndActionCopy")];
    let say = || {
        let message = ClientMessageEvent::new(32, from, atom(&app, "XdndStatus"), status);
        app.x.send_event(false, from, EventMask::NO_EVENT, message).unwrap();
        app.x.flush().unwrap();
    };
    say();
    bridge.until("what it says", |bridge| (bridge.desk.drags.last()? == "dragSays copy true").then_some(()));
    let [x, y] = place();
    bridge.tell("dropped", vec![Wire::List(vec![wire(&file)]), x, y]);
    let (what, with) = asked(&mut bridge, &heard);
    assert_eq!((what.as_str(), with), ("GrantPermissions", vec![text("d0"), text("org.test.Viewer"), may.clone()]));

    // Copied in Files, and pasted.
    bridge.desk.clipboard = file.clone();
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    bridge.until("the keyboard", |_| (app.x.get_input_focus().unwrap().reply().unwrap().focus == app.window).then_some(()));
    // What was copied comes after the keyboard, by a way of its own.
    let clipboard = atom(&app, "CLIPBOARD");
    bridge.until("the clipboard", |_| (app.x.get_selection_owner(clipboard).unwrap().reply().unwrap().owner != x11rb::NONE).then_some(()));
    let links = has(&mut bridge, &app, "CLIPBOARD", "x-special/gnome-copied-files");
    assert_eq!(links, "copy\nfile:///run/flatpak/doc/d0/A%20b.txt");
    let (what, with) = asked(&mut bridge, &heard);
    assert_eq!((what.as_str(), &with[3]), ("AddFull", &may));
}

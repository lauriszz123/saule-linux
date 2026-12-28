//! Where an X11 app is told the pointer is, from end to end: the bridge
//! itself and a real Xwayland, between a stand-in for the window manager
//! (its display service and `saule.wm`) and an X11 window opened here.
//!
//! X keeps the pointer within its screen, so an X screen smaller than a
//! window moves every click past its edge back to it (TLauncher, #161).
//!
//! Needs Xwayland (and the xkbcomp it runs): skipped, saying so, where
//! there is none. `SAULE_NEED_XWAYLAND=1` makes that a failure.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use saule_ipc::{ConnId, Handler, Looper, ObjRef, Wire};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConnectionExt, CreateWindowAux, EventMask, PropMode, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const DISPLAY: u64 = 1;
const WM: u64 = 2;

/// A window the bridge opened: the connection and object to say things
/// about it to, and its size.
struct Shown {
    conn: ConnId,
    events: u32,
    size: (i64, i64),
}

/// The window manager, as far as the bridge sees it.
struct Desk {
    screen: (i64, i64),
    windows: HashMap<i64, Shown>,
}

impl Handler for Desk {
    fn call(&mut self, _: &mut Looper, from: ConnId, key: u64, method: &str, args: Vec<Wire>) -> Result<Vec<Wire>, String> {
        let record = |fields: Vec<(&str, Wire)>| {
            let fields = fields.into_iter().map(|(name, value)| (name.to_string(), value)).collect();
            Ok(vec![Wire::Record { class: "Record".into(), fields }])
        };
        match (key, method, args.as_slice()) {
            (WM, "options", _) => record(vec![("keyboardLayouts", Wire::Str("us".into()))]),
            (WM, "about", _) => record(vec![
                ("screenWidth", Wire::Int(self.screen.0)),
                ("screenHeight", Wire::Int(self.screen.1)),
            ]),
            (DISPLAY, "gpu", _) => Ok(vec![Wire::Bool(false), Wire::Int(2), Wire::Int(0), Wire::Bool(true)]),
            (DISPLAY, "getClipboard", _) => Ok(vec![Wire::Str(String::new())]),
            (DISPLAY, "createWindow", [_, Wire::Int(w), Wire::Int(h), Wire::Object(ObjRef::Remote { id: events, .. }), ..]) => {
                let id = self.windows.len() as i64 + 1;
                self.windows.insert(id, Shown { conn: from, events: *events, size: (*w, *h) });
                Ok(vec![Wire::Int(id)])
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// The bridge, running, with X11 apps' display.
struct Bridge {
    looper: Looper,
    desk: Desk,
    child: Child,
    folder: PathBuf,
    display: String,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
}

impl Bridge {
    /// The bridge on a screen of `screen`, or None where there is no
    /// Xwayland to run.
    fn start(test: &str, screen: (i64, i64)) -> Option<Bridge> {
        if !on_path("Xwayland") || !on_path("xkbcomp") {
            assert!(std::env::var_os("SAULE_NEED_XWAYLAND").is_none(), "Xwayland or xkbcomp is not installed");
            eprintln!("skipped: Xwayland or xkbcomp is not installed");
            return None;
        }
        let folder = std::env::temp_dir().join(format!("saule-bridge-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let services = folder.join("services");
        let apps = folder.join("home/.local/share/applications");
        std::fs::create_dir_all(&services).unwrap();
        std::fs::create_dir_all(&apps).unwrap();
        // An app to open, which is what starts Xwayland.
        std::fs::write(apps.join("nothing.desktop"), "[Desktop Entry]\nType=Application\nName=Nothing\nExec=true\n").unwrap();

        let mut looper = Looper::new();
        looper.publish_at(&services.join("saule.display"), "saule.display", DISPLAY).unwrap();
        looper.publish_at(&services.join("saule.wm"), "saule.wm", WM).unwrap();
        let bridge = |args: &[&str]| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_saule-wayland"));
            command
                .args(args)
                .env("SAULE_SERVICES_DIR", &services)
                .env("SAULE_DISPLAY", "saule.display")
                .env("XDG_RUNTIME_DIR", &folder)
                .env("HOME", folder.join("home"))
                .env_remove("WAYLAND_DISPLAY")
                .env_remove("DISPLAY")
                .stdin(Stdio::null())
                .stdout(Stdio::null());
            command
        };
        let mut child = bridge(&[]).stderr(Stdio::piped()).spawn().unwrap();
        let lines = lines_of(child.stderr.take().unwrap());
        let mut started = Bridge {
            looper,
            desk: Desk { screen, windows: HashMap::new() },
            child,
            folder: folder.clone(),
            display: String::new(),
        };
        started.line(&lines, "listening at");
        let mut open = bridge(&["--open", "nothing"]).stderr(Stdio::null()).spawn().unwrap();
        let ready = started.line(&lines, "X11 apps open at");
        started.display = ready
            .split_whitespace()
            .find(|word| word.starts_with(':'))
            .expect("the bridge says which display")
            .to_string();
        let _ = open.wait();
        Some(started)
    }

    /// The bridge served for a moment.
    fn serve(&mut self) {
        let _ = self.looper.dispatch(&mut self.desk, Some(Duration::from_millis(10)));
    }

    /// Served until the bridge prints a line with `text` in it.
    fn line(&mut self, lines: &Receiver<String>, text: &str) -> String {
        let since = Instant::now();
        let mut said = Vec::new();
        while since.elapsed() < Duration::from_secs(20) {
            self.serve();
            while let Ok(line) = lines.try_recv() {
                if line.contains(text) {
                    return line;
                }
                said.push(line);
            }
        }
        panic!("the bridge never said \"{text}\": {said:#?}");
    }

    /// Say `method` about window `id` to the bridge.
    fn say(&mut self, id: i64, method: &str, args: Vec<Wire>) {
        let shown = &self.desk.windows[&id];
        self.looper.send(shown.conn, shown.events, method, args).unwrap();
    }

    fn pointer(&mut self, id: i64, x: i32, y: i32) {
        self.say(id, "pointer", vec![Wire::Float(f64::from(x)), Wire::Float(f64::from(y))]);
    }

    fn click(&mut self, id: i64) {
        for down in [true, false] {
            self.say(id, "button", vec![Wire::Int(1), Wire::Bool(down)]);
        }
    }

    /// Served until `what` finds what it looks for.
    fn until<T>(&mut self, name: &str, mut what: impl FnMut(&mut Bridge) -> Option<T>) -> T {
        let since = Instant::now();
        while since.elapsed() < Duration::from_secs(10) {
            self.serve();
            if let Some(found) = what(self) {
                return found;
            }
        }
        panic!("waited in vain for {name}");
    }
}

/// `from`'s lines, read as they come so it never waits to be read.
fn lines_of(from: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (send, lines) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                // Still read: a full pipe would stop the bridge.
                continue;
            }
        }
    });
    lines
}

/// An X11 app with one window.
struct App {
    x: RustConnection,
    window: u32,
    root: u32,
}

impl App {
    /// A window of `size`, shown: the app and the window's number here.
    fn open(bridge: &mut Bridge, size: (u16, u16)) -> (App, i64) {
        let (x, screen) = RustConnection::connect(Some(&bridge.display)).unwrap();
        let root = x.setup().roots[screen].root;
        let white = x.setup().roots[screen].white_pixel;
        let window = x.generate_id().unwrap();
        let before = bridge.desk.windows.len();
        let events = EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS | EventMask::STRUCTURE_NOTIFY | EventMask::EXPOSURE;
        let look = CreateWindowAux::new().background_pixel(white).event_mask(events);
        x.create_window(0, window, root, 0, 0, size.0, size.1, 0, WindowClass::INPUT_OUTPUT, 0, &look).unwrap();
        x.change_property8(
            PropMode::REPLACE,
            window,
            x11rb::protocol::xproto::AtomEnum::WM_NAME,
            x11rb::protocol::xproto::AtomEnum::STRING,
            b"Launcher",
        )
        .unwrap();
        x.map_window(window).unwrap();
        x.flush().unwrap();
        let app = App { x, window, root };
        let id = bridge.until("the window", |bridge| {
            let windows = &bridge.desk.windows;
            (windows.len() > before).then(|| windows.keys().max().copied()).flatten()
        });
        assert_eq!(bridge.desk.windows[&id].size, (i64::from(size.0), i64::from(size.1)));
        bridge.say(id, "focus", vec![Wire::Bool(true)]);
        (app, id)
    }

    fn drain(&self) {
        while let Ok(Some(_)) = self.x.poll_for_event() {}
    }

    /// Where the app is told a click at (`x`, `y`) of its window is, in the
    /// window and on the X screen.
    fn clicked(&self, bridge: &mut Bridge, id: i64, x: i32, y: i32) -> [(i16, i16); 2] {
        // Its surface is there a moment after it is shown: the pointer is
        // brought until the app is told of it.
        let mut brought = 0;
        bridge.until("the pointer over the window", |bridge| {
            brought += 1;
            bridge.pointer(id, 10 + brought % 2, 10);
            matches!(self.x.poll_for_event(), Ok(Some(Event::MotionNotify(_)))).then_some(())
        });
        for _ in 0..10 {
            bridge.serve();
        }
        self.drain();
        bridge.pointer(id, x, y);
        bridge.click(id);
        bridge.until("the click", |_| match self.x.poll_for_event() {
            Ok(Some(Event::ButtonPress(e))) => Some([(e.event_x, e.event_y), (e.root_x, e.root_y)]),
            _ => None,
        })
    }

    fn size(&self) -> (u16, u16) {
        let g = self.x.get_geometry(self.window).unwrap().reply().unwrap();
        (g.width, g.height)
    }

    fn screen(&self) -> (u16, u16) {
        let g = self.x.get_geometry(self.root).unwrap().reply().unwrap();
        (g.width, g.height)
    }
}

#[test]
fn a_click_low_and_right_in_a_large_window_lands_where_it_was_made() {
    let Some(mut bridge) = Bridge::start("click", (1920, 1080)) else {
        return;
    };
    // TLauncher's window, and its bar of buttons along the bottom.
    let (app, id) = App::open(&mut bridge, (1040, 638));
    assert_eq!(app.clicked(&mut bridge, id, 300, 200), [(300, 200); 2]);
    assert_eq!(app.clicked(&mut bridge, id, 520, 625), [(520, 625); 2]);
    assert_eq!(app.clicked(&mut bridge, id, 1035, 630), [(1035, 630); 2]);
}

#[test]
fn a_click_lands_where_it_was_made_in_a_window_made_larger() {
    let Some(mut bridge) = Bridge::start("larger", (1920, 1080)) else {
        return;
    };
    let (app, id) = App::open(&mut bridge, (640, 400));
    bridge.say(id, "configure", vec![Wire::Int(1900), Wire::Int(1000)]);
    bridge.until("the size", |_| (app.size() == (1900, 1000)).then_some(()));
    assert_eq!(app.clicked(&mut bridge, id, 1890, 990), [(1890, 990); 2]);
}

#[test]
fn a_window_larger_than_the_screen_is_clicked_all_over() {
    let Some(mut bridge) = Bridge::start("beyond", (1280, 720)) else {
        return;
    };
    let (app, id) = App::open(&mut bridge, (1600, 1200));
    assert_eq!(app.clicked(&mut bridge, id, 1590, 1190), [(1590, 1190); 2]);
}

#[test]
fn x11_apps_are_told_the_screen_s_own_size() {
    let Some(mut bridge) = Bridge::start("screen", (1920, 1080)) else {
        return;
    };
    let (app, _) = App::open(&mut bridge, (640, 400));
    assert_eq!(app.screen(), (1920, 1080));
}

#[test]
fn the_screen_is_its_own_size_again_once_a_larger_window_is_gone() {
    let Some(mut bridge) = Bridge::start("again", (1280, 720)) else {
        return;
    };
    let (app, _) = App::open(&mut bridge, (640, 400));
    let (large, _) = App::open(&mut bridge, (1600, 600));
    bridge.until("a wider screen", |_| (app.screen() == (1600, 720)).then_some(()));
    large.x.destroy_window(large.window).unwrap();
    large.x.flush().unwrap();
    bridge.until("the screen as it was", |_| (app.screen() == (1280, 720)).then_some(()));
}

#[test]
fn a_screen_turned_is_told_to_x11_apps_with_the_next_window() {
    let Some(mut bridge) = Bridge::start("turned", (1280, 800)) else {
        return;
    };
    let (app, _) = App::open(&mut bridge, (640, 400));
    assert_eq!(app.screen(), (1280, 800));
    bridge.desk.screen = (800, 1280);
    let _next = App::open(&mut bridge, (300, 200));
    bridge.until("the screen turned", |_| (app.screen() == (800, 1280)).then_some(()));
}

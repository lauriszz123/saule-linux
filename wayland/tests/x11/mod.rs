//! The bridge itself and a real Xwayland, between a stand-in for the window
//! manager (its display service and `saule.wm`) and an X11 app opened here:
//! what the tests of X11 windows, `x11_*.rs`, are written with.
//!
//! Needs Xwayland (and the xkbcomp it runs): skipped, saying so, where
//! there is none. `SAULE_NEED_XWAYLAND=1` makes that a failure.

// Each file of tests uses a part of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use saule_ipc::{ConnId, Handler, Looper, ObjRef, SharedMemory, Wire};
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
pub struct Shown {
    conn: ConnId,
    events: u32,
    pub size: (i64, i64),
    pub resizable: bool,
    pub title: String,
    /// What app it was said to be (`setApp`), and the cursor over it.
    pub app: String,
    pub cursor: String,
    /// Whether its frames keep their alpha (`setGlass`).
    pub glass: bool,
    /// Its app wants typed text (`setTextInput`).
    pub typing: bool,
    /// How many times it said so.
    pub typed: u32,
    pub fullscreen: bool,
    /// What it shows: its pixels in shared memory, and their size.
    memory: Option<(SharedMemory, i64, i64)>,
    /// The app's own buffer it shows instead, of those it was given.
    pub shared: Option<i64>,
    /// How many frames it has shown.
    pub frames: u32,
    /// The part its last frame said was drawn anew (x, y, w, h), none for all.
    pub part: Vec<i64>,
}

impl Shown {
    /// The size of the frame it shows.
    pub fn frame(&self) -> Option<(i64, i64)> {
        self.memory.as_ref().filter(|_| self.frames > 0).map(|(_, w, h)| (*w, *h))
    }

    pub fn pixel(&self, x: i64, y: i64) -> u32 {
        let (memory, w, _) = self.memory.as_ref().expect("a frame");
        let at = ((y * w + x) * 4) as usize;
        u32::from_le_bytes(memory.as_slice()[at..at + 4].try_into().unwrap())
    }
}

/// A window's title less the app it was said with (`asks.rs`).
fn untold(title: &str) -> String {
    match title.strip_prefix("\tapp\t") {
        Some(rest) => rest.splitn(3, '\t').nth(2).unwrap_or_default().to_string(),
        None => title.to_string(),
    }
}

/// The window manager, as far as the bridge sees it.
pub struct Desk {
    pub screen: (i64, i64),
    pub scale: f64,
    /// Whether it draws on a chip that takes in apps' buffers.
    pub chip: bool,
    pub windows: HashMap<i64, Shown>,
    /// The window the pointer is held for (`holdPointer`).
    pub holding: Option<i64>,
    /// Where every window is on the screen, and the room menus have, as
    /// `windowPlace` answers; None for a window manager that has no such
    /// call.
    pub place: Option<[i64; 6]>,
    /// The windows asked to the front (`activateWindow`), and for how long
    /// the computer was last asked to stay awake.
    pub activated: Vec<i64>,
    pub awake: Option<i64>,
    /// What was asked of each window's frame, as it came: `setOwnFrame`,
    /// `zoom` and the like, with what they said, and what of it is to be
    /// covered (a title beginning with a tab).
    pub asked: Vec<(i64, String)>,
    /// What was copied last, by any app.
    pub clipboard: String,
    /// Who listens for what is of no window, and what was said of drags.
    ear: Option<(ConnId, u32)>,
    pub drags: Vec<String>,
    /// What was said of what is copied, and the picture chosen since.
    pub copies: Vec<Vec<String>>,
    pub chosen: String,
    /// Whether it is a window manager that is told who keeps what on, and
    /// what it was told.
    pub keeps: bool,
    pub kept: Vec<(String, String, i64)>,
    /// The menu it was last asked to open under an item in the bar: whose,
    /// and its lines' ids and titles.
    pub menu: Option<(i64, Vec<(String, String)>)>,
    /// The notifications it was asked to show (`noticeOf`): the app, the
    /// title, the words and the buttons, numbered from 1.
    pub notices: Vec<(String, String, String, Vec<String>)>,
    /// How many it has opened, the last one's number.
    pub opened: i64,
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
                ("screenScale", Wire::Float(self.scale)),
            ]),
            (WM, "windowPlace", [Wire::Int(_)]) => match self.place {
                Some(place) => Ok(vec![Wire::List(place.into_iter().map(Wire::Int).collect())]),
                None => Err("no call `windowPlace`".into()),
            },
            (WM, "activateWindow", [Wire::Int(id)]) => {
                self.activated.push(*id);
                Ok(Vec::new())
            }
            (WM, "listen", [Wire::Object(ObjRef::Remote { id, .. })]) => {
                self.ear = Some((from, *id));
                Ok(Vec::new())
            }
            (WM, "followDrags" | "startDrag" | "dragSays" | "dragDone", said) => {
                let mut line = method.to_string();
                for each in said {
                    match each {
                        Wire::Str(text) => line += &format!(" {text}"),
                        Wire::Bool(on) => line += &format!(" {on}"),
                        Wire::List(all) => all.iter().for_each(|one| {
                            if let Wire::Str(text) = one {
                                line += &format!(" {text}");
                            }
                        }),
                        _ => {}
                    }
                }
                self.drags.push(line);
                Ok(Vec::new())
            }
            (WM, "copied" | "copiedSecret", said) => {
                let mut line = vec![method.to_string()];
                line.extend(said.iter().map(|each| match each {
                    Wire::Str(text) => text.clone(),
                    other => format!("{other:?}"),
                }));
                self.copies.push(line);
                Ok(Vec::new())
            }
            (WM, "copyChosen", _) => Ok(vec![Wire::Str(self.chosen.clone())]),
            (WM, "keepAwake", [Wire::Str(who), Wire::Str(what), Wire::Int(seconds)]) => {
                if !self.keeps {
                    return Err("no call `keepAwake`".into());
                }
                self.kept.push((who.clone(), what.clone(), *seconds));
                Ok(Vec::new())
            }
            (WM, "statusMenu", [Wire::Int(id), Wire::Record { fields, .. }]) => {
                let said = |line: &Wire, wanted: &str| match line {
                    Wire::Record { fields, .. } => match fields.iter().find(|(name, _)| name == wanted) {
                        Some((_, Wire::Str(text))) => text.clone(),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                if let Some((_, Wire::List(items))) = fields.iter().find(|(name, _)| name == "items") {
                    // Every field of `BarMenuItem`: one left out comes as nil there.
                    for line in items {
                        let Wire::Record { fields, .. } = line else { continue };
                        let names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
                        assert_eq!(names, ["id", "title", "keys", "enabled", "checked", "within"]);
                    }
                    self.menu = Some((*id, items.iter().map(|line| (said(line, "id"), said(line, "title"))).collect()));
                }
                Ok(Vec::new())
            }
            (WM, "noticeOf", [Wire::Str(app), Wire::Str(title), Wire::Str(body), Wire::List(buttons), Wire::Int(_)]) => {
                let buttons = buttons.iter().map(|word| if let Wire::Str(word) = word { word.clone() } else { String::new() });
                self.notices.push((app.clone(), title.clone(), body.clone(), buttons.collect()));
                Ok(vec![Wire::Int(self.notices.len() as i64)])
            }
            (WM, "stayAwake", [Wire::Int(seconds)]) => {
                self.awake = Some(*seconds);
                Ok(Vec::new())
            }
            (DISPLAY, "attach", _) => {
                let mut args = args.into_iter();
                let (Some(Wire::Int(id)), Some(Wire::Shm(handle, len)), Some(Wire::Int(w)), Some(Wire::Int(h))) =
                    (args.next(), args.next(), args.next(), args.next())
                else {
                    return Err("attach(id, pixels, w, h)".into());
                };
                let memory = SharedMemory::from_fd(handle, len as usize).map_err(|e| e.to_string())?;
                if let Some(shown) = self.windows.get_mut(&id) {
                    shown.memory = Some((memory, w, h));
                }
                Ok(Vec::new())
            }
            (DISPLAY, "commit", [Wire::Int(id), part @ ..]) => {
                let shown = self.windows.get_mut(id).ok_or("a frame of no window")?;
                shown.frames += 1;
                shown.part = part.iter().filter_map(|n| if let Wire::Int(n) = n { Some(*n) } else { None }).collect();
                Ok(Vec::new())
            }
            (DISPLAY, "setTitle", [Wire::Int(id), Wire::Str(text)])
                if ["\tcover", "\tleast", "\thold"].iter().any(|kind| text.starts_with(kind)) =>
            {
                self.asked.push((*id, text.trim_start().replace('\t', " ")));
                Ok(Vec::new())
            }
            // What app it is, with its title: still over what it was over.
            (DISPLAY, "setTitle", [Wire::Int(id), Wire::Str(text)]) if text.starts_with("\tapp\t") => {
                if let Some(shown) = self.windows.get_mut(id).filter(|shown| !shown.title.starts_with("\tover\t")) {
                    shown.title = untold(text);
                }
                Ok(Vec::new())
            }
            (DISPLAY, "setTitle" | "setApp" | "setCursor", [Wire::Int(id), Wire::Str(text)]) => {
                if let Some(shown) = self.windows.get_mut(id) {
                    *match method {
                        "setTitle" => &mut shown.title,
                        "setApp" => &mut shown.app,
                        _ => &mut shown.cursor,
                    } = text.clone();
                }
                Ok(Vec::new())
            }
            (DISPLAY, "setGlass", [Wire::Int(id), Wire::List(parts)]) => {
                if let Some(shown) = self.windows.get_mut(id) {
                    shown.glass = !parts.is_empty();
                }
                Ok(Vec::new())
            }
            (DISPLAY, "setTextInput" | "setFullscreen", [Wire::Int(id), Wire::Bool(on)]) => {
                if let Some(shown) = self.windows.get_mut(id) {
                    shown.typed += u32::from(method == "setTextInput" && *on);
                    *if method == "setTextInput" { &mut shown.typing } else { &mut shown.fullscreen } = *on;
                }
                Ok(Vec::new())
            }
            (DISPLAY, "gpu", _) if self.chip => Ok(vec![Wire::Bool(true), Wire::Int(3), Wire::Int(2), Wire::Bool(true)]),
            (DISPLAY, "gpu", _) => Ok(vec![Wire::Bool(false), Wire::Int(2), Wire::Int(0), Wire::Bool(true)]),
            (DISPLAY, "commitShared", [Wire::Int(id), Wire::Int(index), ..]) => {
                let shown = self.windows.get_mut(id).ok_or("a frame of no window")?;
                shown.frames += 1;
                shown.shared = Some(*index);
                Ok(Vec::new())
            }
            (DISPLAY, "getClipboard", _) => Ok(vec![Wire::Str(self.clipboard.clone())]),
            (DISPLAY, "setClipboard", [Wire::Str(text)]) => {
                self.clipboard = text.clone();
                Ok(Vec::new())
            }
            (DISPLAY, "createWindow", [Wire::Str(title), Wire::Int(w), Wire::Int(h), Wire::Object(ObjRef::Remote { id: events, .. }), Wire::Bool(resizable)]) => {
                self.opened += 1;
                let id = self.opened;
                self.windows.insert(id, Shown {
                    conn: from,
                    events: *events,
                    size: (*w, *h),
                    resizable: *resizable,
                    title: untold(title),
                    app: String::new(),
                    cursor: String::new(),
                    glass: false,
                    typing: false,
                    typed: 0,
                    fullscreen: false,
                    memory: None,
                    shared: None,
                    frames: 0,
                    part: Vec::new(),
                });
                Ok(vec![Wire::Int(id)])
            }
            (DISPLAY, "holdPointer", [Wire::Int(id), Wire::Bool(on)]) => {
                self.holding = on.then_some(*id);
                Ok(Vec::new())
            }
            (DISPLAY, "close", [Wire::Int(id)]) => {
                self.windows.remove(id);
                Ok(Vec::new())
            }
            (DISPLAY, "setOwnFrame", [Wire::Int(id), Wire::Bool(on)]) => {
                self.asked.push((*id, format!("{method} {on}")));
                Ok(Vec::new())
            }
            (DISPLAY, "setTitleBar", [Wire::Int(id), Wire::Float(height)]) => {
                self.asked.push((*id, format!("{method} {height}")));
                Ok(Vec::new())
            }
            (DISPLAY, "zoom" | "minimise" | "titleAction" | "startMove", [Wire::Int(id)]) => {
                self.asked.push((*id, method.to_string()));
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }
}

/// The bridge, running, with X11 apps' display.
pub struct Bridge {
    looper: Looper,
    pub desk: Desk,
    pub child: Child,
    pub folder: PathBuf,
    pub display: String,
    /// An X11 app with no window.
    pub first: Option<RustConnection>,
}

/// The processes that run in the world of the test folder `folder`: told so
/// as they were started, which the bus and what that starts hand on.
/// What another run started may be known only by its command line (the bus's
/// has its settings there): each run may have a user namespace of its own.
fn running_in(folder: &std::path::Path) -> Vec<i32> {
    use std::os::unix::ffi::OsStrExt;
    let told = [b"XDG_RUNTIME_DIR=", folder.as_os_str().as_bytes()].concat();
    let bus = [b"--config-file=", folder.as_os_str().as_bytes(), b"/saule-bus.conf"].concat();
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|pid| {
            let said = std::fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
            let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            said.split(|byte| *byte == 0).any(|each| each == told)
                || line.split(|byte| *byte == 0).any(|each| each.ends_with(&bus))
        })
        .collect()
}

/// Every one of them ended, and those they start meanwhile; and the folder
/// gone. Asked first: an Xwayland takes its display's lock away with it.
fn clear(folder: &std::path::Path) {
    end_all(folder, None);
    let _ = std::fs::remove_dir_all(folder);
}

fn end_all(folder: &std::path::Path, but: Option<u32>) {
    for round in 0..150 {
        let mut left = running_in(folder);
        left.retain(|pid| but != Some(*pid as u32));
        if left.is_empty() {
            break;
        }
        let signal = if round < 100 { libc::SIGTERM } else { libc::SIGKILL };
        for pid in left {
            // SAFETY: a process of a test's own world, by its folder's name.
            unsafe { libc::kill(pid, signal) };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What tests left that were stopped before they could clear up (a time
/// limit, Ctrl-C): their folders are named by their process.
fn clear_after_others() {
    for entry in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let whose = name.strip_prefix("saule-bridge-").and_then(|rest| rest.rsplit('-').next()?.parse::<u32>().ok());
        if whose.is_some_and(|pid| !std::path::Path::new(&format!("/proc/{pid}")).exists()) {
            clear(&entry.path());
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // Its Xwayland first, while the display's number is still taken: an
        // app of the next bridge there could come to the one that ends.
        end_all(&self.folder, Some(self.child.id()));
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Its displays' locks, left: two of the next bridges could both take
        // one over.
        for number in 0..40 {
            let lock = PathBuf::from(format!("/tmp/.X{number}-lock"));
            let whose = std::fs::read_to_string(&lock).unwrap_or_default();
            if whose.trim() == self.child.id().to_string() {
                let _ = std::fs::remove_file(format!("/tmp/.X11-unix/X{number}"));
                let _ = std::fs::remove_file(lock);
            }
        }
        // And what it still started.
        clear(&self.folder);
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(name).is_file()))
}

/// The bridge's program, to be run with `args` in `folder`'s world.
fn command(folder: &std::path::Path, args: &[&str]) -> Command {
    // `BRIDGE=…` tries another build: an older one, to see it fail.
    let mut command = Command::new(std::env::var("BRIDGE").unwrap_or(env!("CARGO_BIN_EXE_saule-wayland").into()));
    command
        .args(args)
        .env("SAULE_SERVICES_DIR", folder.join("services"))
        .env("SAULE_DISPLAY", "saule.display")
        .env("XDG_RUNTIME_DIR", folder)
        .env("HOME", folder.join("home"))
        // None there, unless a test writes one (`frames.rs`).
        .env("SAULE_LOOK", folder.join("look"))
        .env("SAULE_X11_IDLE", "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    command
}

impl Bridge {
    /// The app with the entry `id` opened, as the window manager has init
    /// do it.
    pub fn open(&mut self, id: &str) {
        let mut asked = command(&self.folder, &["--open", id]).stderr(Stdio::null()).spawn().unwrap();
        self.until("the app opened", |_| asked.try_wait().unwrap());
    }

    /// The bridge on a screen of `screen`, or None where there is no
    /// Xwayland to run.
    pub fn start(test: &str, screen: (i64, i64)) -> Option<Bridge> {
        Bridge::start_on(test, screen, false)
    }

    /// The same, drawing on a graphics chip or not.
    pub fn start_on(test: &str, screen: (i64, i64), chip: bool) -> Option<Bridge> {
        if !on_path("Xwayland") || !on_path("xkbcomp") {
            assert!(std::env::var_os("SAULE_NEED_XWAYLAND").is_none(), "Xwayland or xkbcomp is not installed");
            eprintln!("skipped: Xwayland or xkbcomp is not installed");
            return None;
        }
        static OTHERS: std::sync::Once = std::sync::Once::new();
        OTHERS.call_once(clear_after_others);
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
        let bridge = |args: &[&str]| command(&folder, args);
        let mut child = bridge(&[]).stderr(Stdio::piped()).spawn().unwrap();
        let lines = lines_of(child.stderr.take().unwrap());
        let mut started = Bridge {
            looper,
            desk: Desk {
                screen,
                scale: 1.0,
                chip,
                windows: HashMap::new(),
                holding: None,
                place: None,
                activated: Vec::new(),
                awake: None,
                asked: Vec::new(),
                clipboard: String::new(),
                ear: None,
                drags: Vec::new(),
                copies: Vec::new(),
                chosen: String::new(),
                keeps: false,
                kept: Vec::new(),
                menu: None,
                notices: Vec::new(),
                opened: 0,
            },
            child,
            folder: folder.clone(),
            display: String::new(),
            first: None,
        };
        started.line(&lines, "listening at");
        let mut open = bridge(&["--open", "nothing"]).stderr(Stdio::null()).spawn().unwrap();
        // Where it listens, before an Xwayland of its own takes a display.
        started.display = started.until("its display", |bridge| {
            let pid = bridge.child.id().to_string();
            // Its own, or, of a bridge before it listened itself, that of
            // the Xwayland it started.
            let its = |n: &u32| {
                let whose = std::fs::read_to_string(format!("/tmp/.X{n}-lock")).unwrap_or_default();
                let stat = std::fs::read_to_string(format!("/proc/{}/stat", whose.trim())).unwrap_or_default();
                whose.trim() == pid || stat.rsplit(')').next().and_then(|rest| rest.split_whitespace().nth(1)) == Some(&pid)
            };
            (0..40).find(its).map(|n| format!(":{n}"))
        });
        started.connect();
        let _ = open.wait();
        Some(started)
    }

    /// An X11 app come, for as long as the test runs.
    pub fn connect(&mut self) {
        let display = self.display.clone();
        let first = std::thread::spawn(move || RustConnection::connect(Some(&display)).map(|made| made.0).map_err(|e| e.to_string()));
        self.until("Xwayland", |_| first.is_finished().then_some(()));
        self.first = Some(first.join().unwrap().expect("an X server"));
    }

    /// The process of the Xwayland it started.
    pub fn server(&self) -> Option<i32> {
        self.child_named("Xwayland")
    }

    fn child_named(&self, wanted: &str) -> Option<i32> {
        let children = format!("/proc/{0}/task/{0}/children", self.child.id());
        let children = std::fs::read_to_string(children).unwrap_or_default();
        let named = |pid: &&str| std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|name| name.trim() == wanted);
        children.split_whitespace().find(named).map(|pid| pid.parse().unwrap())
    }

    /// Notification `number` answered as `action`.
    pub fn answer_notice(&mut self, number: i64, action: &str) {
        let (conn, events) = self.desk.ear.expect("the bridge listens");
        let said = vec![Wire::Int(number), Wire::Str(action.into()), Wire::Str(String::new())];
        self.looper.send(conn, events, "noticeAnswered", said).unwrap();
    }

    /// The bridge served for a moment.
    pub fn serve(&mut self) {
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
    #[track_caller]
    pub fn say(&mut self, id: i64, method: &str, args: Vec<Wire>) {
        let shown = &self.desk.windows[&id];
        self.looper.send(shown.conn, shown.events, method, args).unwrap();
    }

    /// Say `method` to who listens to the window manager.
    pub fn tell(&mut self, method: &str, args: Vec<Wire>) {
        let (conn, ear) = self.desk.ear.expect("the bridge listens");
        self.looper.send(conn, ear, method, args).unwrap();
    }

    pub fn pointer(&mut self, id: i64, x: i32, y: i32) {
        self.say(id, "pointer", vec![Wire::Float(f64::from(x)), Wire::Float(f64::from(y))]);
    }

    pub fn click(&mut self, id: i64) {
        for down in [true, false] {
            self.say(id, "button", vec![Wire::Int(1), Wire::Bool(down)]);
        }
    }

    /// Served until `what` finds what it looks for.
    pub fn until<T>(&mut self, name: &str, mut what: impl FnMut(&mut Bridge) -> Option<T>) -> T {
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
pub fn lines_of(from: impl std::io::Read + Send + 'static) -> Receiver<String> {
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
pub struct App {
    pub x: RustConnection,
    pub window: u32,
    pub root: u32,
}

impl App {
    /// A window of `size`, shown and given the keyboard: the app and the
    /// window's number here.
    pub fn open(bridge: &mut Bridge, size: (u16, u16)) -> (App, i64) {
        let (app, id) = App::open_as(bridge, size, |_, _| {});
        assert_eq!(bridge.desk.windows[&id].size, (i64::from(size.0), i64::from(size.1)));
        bridge.say(id, "focus", vec![Wire::Bool(true)]);
        (app, id)
    }

    /// A window of `size`, shown once `hints` has said of it what an app
    /// says of its own.
    pub fn open_as(bridge: &mut Bridge, size: (u16, u16), hints: impl FnOnce(&RustConnection, u32)) -> (App, i64) {
        let (x, screen) = RustConnection::connect(Some(&bridge.display)).unwrap();
        let root = x.setup().roots[screen].root;
        let white = x.setup().roots[screen].white_pixel;
        let window = x.generate_id().unwrap();
        let before = bridge.desk.opened;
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
        hints(&x, window);
        x.map_window(window).unwrap();
        x.flush().unwrap();
        let app = App { x, window, root };
        let id = bridge.until("the window", |bridge| {
            (bridge.desk.opened > before).then_some(bridge.desk.opened)
        });
        (app, id)
    }

    pub fn drain(&self) {
        while let Ok(Some(_)) = self.x.poll_for_event() {}
    }

    /// Where the app is told a click at (`x`, `y`) of its window is, in the
    /// window and on the X screen.
    pub fn clicked(&self, bridge: &mut Bridge, id: i64, x: i32, y: i32) -> [(i16, i16); 2] {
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

    pub fn size(&self) -> (u16, u16) {
        let g = self.x.get_geometry(self.window).unwrap().reply().unwrap();
        (g.width, g.height)
    }

    pub fn screen(&self) -> (u16, u16) {
        let g = self.x.get_geometry(self.root).unwrap().reply().unwrap();
        (g.width, g.height)
    }
}

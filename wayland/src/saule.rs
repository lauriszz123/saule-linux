//! The bridge's side of the Saule display protocol (saule-shine's
//! `protocol.rs`): each Wayland window is a window of the display server,
//! made with `createWindow`, its frames in shared memory (`attach`,
//! `commit`), and what happens to it (`configure`, `key`, `pointer`, …)
//! sent back as calls on an events object of its own. One connection
//! carries them all.
//!
//! What the display server calls is not acted on here, where the Wayland
//! side cannot be reached, but queued (`Inbox`) and taken by the main
//! loop (`take`).
//!
//! The same looper serves `saule.wayland`, for Settings: the Linux apps
//! there are (`apps`), opening one (`open`), and how many windows are
//! open (`windows`).

use std::collections::HashMap;
use std::time::Duration;

use saule_ipc::{CallError, ConnId, Handler, Looper, ObjRef, SharedMemory, Wire, ROOT};
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::allocator::Buffer;

use crate::awake::{Keep, What};
use crate::compose::Area;
use crate::popups::Place;

/// The events object's interface, as Shine's own windows name it.
const EVENTS_INTERFACE: &str = "ShineWindowEvents";

/// Under what name Settings finds the bridge.
pub const SERVICE: &str = "saule.wayland";

/// Where in the person's runtime folder the service's socket is.
pub const SOCKET: &str = "saule-wayland.sock";

/// The key the service's own object is exported under: window events
/// take the keys from 1 up.
const SERVICE_KEY: u64 = 0;

/// Ask the bridge that is running to open the app `id`, with `link` where
/// it is to open one: true when it would.
pub fn open_in_running(id: &str, link: Option<&str>) -> bool {
    // A bridge started just now for this (init's launcher, after it had
    // stopped) is listening within moments: waited for, five seconds at most.
    let opened = ask_running("open", std::iter::once(id).chain(link), 50);
    // Then a moment for it to be acted on, which is on the bridge's next
    // turn.
    std::thread::sleep(Duration::from_millis(200));
    opened
}

/// Ask the bridge that is running to bring the app `id` to the front.
pub fn raise_in_running(id: &str) -> bool {
    ask_running("raise", [id].into_iter(), 0)
}

/// `method` asked of the bridge that is running, tried again `tries` times,
/// a tenth of a second apart, where it is not there.
fn ask_running<'a>(method: &str, words: impl Iterator<Item = &'a str>, mut tries: u32) -> bool {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let mut looper = Looper::new();
    let socket = std::path::Path::new(&runtime).join(SOCKET);
    let conn = loop {
        match looper.connect_at(&socket) {
            Ok(conn) => break conn,
            Err(_) if tries > 0 => {
                tries -= 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return false,
        }
    };
    let said = words.map(|part| Wire::Str(part.to_string())).collect();
    let reply = looper.call(&mut Inbox::default(), conn, ROOT, method, said);
    matches!(reply.ok().and_then(|r| r.into_iter().next()), Some(Wire::Bool(true)))
}

/// Something the display server said about a window (by its events key).
#[derive(Debug)]
pub enum Said {
    Configure(i64, i64),
    Key(String, bool),
    Text(String),
    Pointer(f64, f64),
    /// The pointer, held in place (`hold_pointer`), would have moved so
    /// far, the mouse itself having gone so far.
    Moved((f64, f64), (f64, f64)),
    /// Whether the pointer is a finger, from now on.
    Touch(bool),
    Leave,
    Button(i64, bool),
    Wheel(f64, f64),
    /// Two fingers drawn apart (above 1) or together since the last, about
    /// a point of the window: a pinch.
    Zoom(f64, f64, f64),
    Focus(bool),
    Close,
    Timing(f64, f64),
    /// How many of the screen's pixels a point is, from now on.
    Scale(f64),
}

/// Files the window manager carries, dragged by the pointer: over a window
/// here (its number, and where on it in points), with what the keys held ask
/// for; and what became of a drag begun here.
pub enum Drags {
    Entered(i64, Vec<String>, f64, f64, String),
    /// No drag: a window fills the screen, or no longer, by the window
    /// manager's doing (`WmAppEvents.fullScreen`).
    Full(i64, bool),
    Moved(f64, f64, String),
    Left,
    Dropped(Vec<String>, f64, f64),
    Ended,
}

/// The object the window manager says things to that are of no window.
const WM_KEY: u64 = u64::MAX - 1;

/// What Settings asked of the service that is the main loop's to do.
pub struct Service {
    /// Apps, by their entry, each with the link it is to open.
    pub opened: Vec<(String, Option<String>)>,
    /// Apps to bring to the front, by their entry.
    pub raised: Vec<String>,
}

#[derive(Default)]
struct Inbox {
    raised: Vec<String>,
    said: Vec<(u64, Said)>,
    drags: Vec<Drags>,
    windows: usize,
    opened: Vec<(String, Option<String>)>,
    gone: bool,
    /// The connection to the display server: the one whose closing is
    /// the end (Settings' come and go, as does the one to `saule.wm`).
    display: Option<ConnId>,
}

fn int(w: &Wire) -> Option<i64> {
    match w {
        Wire::Int(i) => Some(*i),
        Wire::Float(f) => Some(*f as i64),
        _ => None,
    }
}

fn float(w: &Wire) -> Option<f64> {
    match w {
        Wire::Float(f) => Some(*f),
        Wire::Int(i) => Some(*i as f64),
        _ => None,
    }
}

fn boolean(w: &Wire) -> bool {
    matches!(w, Wire::Bool(true))
}

impl Handler for Inbox {
    fn call(
        &mut self,
        _: &mut Looper,
        _: ConnId,
        key: u64,
        method: &str,
        args: Vec<Wire>,
    ) -> Result<Vec<Wire>, String> {
        if key == SERVICE_KEY {
            return self.service(method, args);
        }
        if key == WM_KEY {
            self.of_the_desktop(method, args);
            return Ok(Vec::new());
        }
        let said = match (method, args.as_slice()) {
            ("configure", [w, h]) => Said::Configure(int(w).unwrap_or(0), int(h).unwrap_or(0)),
            ("key", [Wire::Str(name), down, ..]) => Said::Key(name.clone(), boolean(down)),
            ("text", [Wire::Str(text)]) => Said::Text(text.clone()),
            ("pointer", [x, y]) => Said::Pointer(float(x).unwrap_or(0.0), float(y).unwrap_or(0.0)),
            ("moved", [dx, dy, raw_x, raw_y]) => {
                let by = |w: &Wire| float(w).unwrap_or(0.0);
                Said::Moved((by(dx), by(dy)), (by(raw_x), by(raw_y)))
            }
            ("touch", [touching]) => Said::Touch(boolean(touching)),
            ("leave", []) => Said::Leave,
            ("button", [b, down]) => Said::Button(int(b).unwrap_or(0), boolean(down)),
            ("wheel", [dx, dy]) => Said::Wheel(float(dx).unwrap_or(0.0), float(dy).unwrap_or(0.0)),
            ("zoom", [scale, x, y]) => {
                Said::Zoom(float(scale).unwrap_or(1.0), float(x).unwrap_or(0.0), float(y).unwrap_or(0.0))
            }
            ("focus", [focused]) => Said::Focus(boolean(focused)),
            ("close", []) => Said::Close,
            ("timing", [delay, interval, ..]) => {
                Said::Timing(float(delay).unwrap_or(0.5), float(interval).unwrap_or(0.03))
            }
            ("scale", [scale]) => Said::Scale(float(scale).unwrap_or(1.0)),
            _ => return Ok(Vec::new()),
        };
        self.said.push((key, said));
        Ok(Vec::new())
    }

    fn disconnected(&mut self, _: &mut Looper, conn: ConnId) {
        if self.display == Some(conn) {
            self.gone = true;
        }
    }
}

fn words(list: &[Wire]) -> Vec<String> {
    let word = |w: &Wire| if let Wire::Str(text) = w { Some(text.clone()) } else { None };
    list.iter().filter_map(word).collect()
}

impl Inbox {
    /// What the window manager says that is of no window (`WmAppEvents`).
    fn of_the_desktop(&mut self, method: &str, args: Vec<Wire>) {
        let at = |w: &Wire| float(w).unwrap_or(0.0);
        self.drags.push(match (method, args.as_slice()) {
            ("dragEntered", [id, Wire::List(paths), x, y, Wire::Str(wish)]) => {
                Drags::Entered(int(id).unwrap_or(0), words(paths), at(x), at(y), wish.clone())
            }
            ("dragMoved", [x, y, Wire::Str(wish)]) => Drags::Moved(at(x), at(y), wish.clone()),
            ("dragLeft", _) => Drags::Left,
            ("fullScreen", [id, on]) => Drags::Full(int(id).unwrap_or(0), boolean(on)),
            ("dropped", [Wire::List(paths), x, y]) => Drags::Dropped(words(paths), at(x), at(y)),
            ("dragEnded", _) => Drags::Ended,
            ("noticeAnswered", [card, Wire::Str(action), ..]) => {
                return crate::notices::answered(int(card).unwrap_or(0), action);
            }
            _ => return,
        });
    }

    fn service(&mut self, method: &str, args: Vec<Wire>) -> Result<Vec<Wire>, String> {
        match (method, args.as_slice()) {
            ("apps", []) => Ok(vec![Wire::List(
                crate::apps::installed()
                    .into_iter()
                    .map(|app| Wire::Str(format!("{}\t{}", app.id, app.name)))
                    .collect(),
            )]),
            ("open", [Wire::Str(id)]) => {
                self.opened.push((id.clone(), None));
                Ok(vec![Wire::Bool(crate::apps::opens(id, None))])
            }
            // The same, with a link for it.
            ("open", [Wire::Str(id), Wire::Str(link)]) => {
                self.opened.push((id.clone(), Some(link.clone())));
                Ok(vec![Wire::Bool(crate::apps::opens(id, Some(link)))])
            }
            // A notification of the app's was clicked (`notices.rs`).
            ("raise", [Wire::Str(id)]) => {
                self.raised.push(id.clone());
                Ok(vec![Wire::Bool(true)])
            }
            ("windows", []) => Ok(vec![Wire::Int(self.windows as i64)]),
            _ => Err(format!("{SERVICE} has no call `{method}`")),
        }
    }
}

/// A window of the display server's: its number there, and the shared
/// memory its frames are in.
struct Shown {
    id: i64,
    frame: Option<(SharedMemory, usize, usize)>,
}

pub struct Display {
    looper: Looper,
    conn: ConnId,
    inbox: Inbox,
    windows: HashMap<u64, Shown>,
    next_key: u64,
    /// Whether the window manager says where windows are (`place`), and so
    /// shows menus in windows of their own; None before it was asked.
    places: Option<bool>,
    /// The window manager, listened to for what is of no window.
    wm: Option<ConnId>,
}

impl Display {
    /// Connect to the display server named in `SAULE_DISPLAY`, and serve
    /// `saule.wayland`.
    pub fn connect() -> Result<Display, String> {
        let service = std::env::var("SAULE_DISPLAY").unwrap_or_else(|_| "saule.display".into());
        let mut looper = Looper::new();
        // The window manager asks for the bridge as it starts, a moment
        // before its display service is there: waited for, a while.
        let mut tries = 0;
        let conn = loop {
            match looper.connect(&service) {
                Ok(conn) => break conn,
                Err(_) if tries < 60 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(e) => return Err(format!("no display server at `{service}`: {e}")),
            }
        };
        // In the person's own folder: the services folder apps are given
        // is the window manager's to publish in. Init links the service's
        // name there to this (`SOCKET`).
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
        let socket = std::path::Path::new(&runtime).join(SOCKET);
        let _ = std::fs::remove_file(&socket);
        if let Err(e) = looper.publish_at(&socket, SERVICE, SERVICE_KEY) {
            eprintln!("saule-wayland: could not serve {SERVICE}: {e}");
        }
        Ok(Display {
            looper,
            conn,
            inbox: Inbox {
                display: Some(conn),
                ..Inbox::default()
            },
            windows: HashMap::new(),
            next_key: 1,
            places: None,
            wm: None,
        })
    }

    /// What to wait on for the display server and Settings.
    pub fn fds(&self) -> Vec<std::os::fd::RawFd> {
        self.looper.raw_fds()
    }

    /// Everything that has arrived, without waiting.
    pub fn pump(&mut self) {
        for _ in 0..16 {
            match self.looper.dispatch(&mut self.inbox, Some(Duration::ZERO)) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    }

    /// The display server has gone: so has every window, and the bridge.
    pub fn gone(&self) -> bool {
        self.inbox.gone || !self.looper.is_open(self.conn)
    }

    /// What was said since the last time, by window key.
    pub fn take(&mut self) -> Vec<(u64, Said)> {
        std::mem::take(&mut self.inbox.said)
    }

    /// What Settings asked to be opened since the last time.
    pub fn service(&mut self, windows: usize) -> Service {
        self.inbox.windows = windows;
        Service {
            opened: std::mem::take(&mut self.inbox.opened),
            raised: std::mem::take(&mut self.inbox.raised),
        }
    }

    /// A new window, `w`×`h` to start with, or for good where it is not
    /// `resizable`: its key, by which what is said about it comes back.
    pub fn open(&mut self, title: &str, w: i64, h: i64, resizable: bool) -> Option<u64> {
        let key = self.next_key;
        self.next_key += 1;
        let reply = self.looper.call(
            &mut self.inbox,
            self.conn,
            ROOT,
            "createWindow",
            vec![
                Wire::Str(title.to_string()),
                Wire::Int(w.max(1)),
                Wire::Int(h.max(1)),
                Wire::Object(ObjRef::Local {
                    key,
                    interface: EVENTS_INTERFACE.into(),
                }),
                Wire::Bool(resizable),
            ],
        );
        let id = reply.ok()?.first().and_then(int)?;
        self.windows.insert(key, Shown { id, frame: None });
        Some(key)
    }

    /// Show `pixels` (`w`×`h`, `0x00RRGGBB`) in window `key`: only the
    /// `part` of them that changed, where that is all, which is all that
    /// is copied and taken in by the display server.
    pub fn show(&mut self, key: u64, pixels: &[u32], w: usize, h: usize, mut part: Option<crate::compose::Area>) {
        let Some(shown) = self.windows.get_mut(&key) else {
            return;
        };
        let id = shown.id;
        if !matches!(&shown.frame, Some((_, fw, fh)) if *fw == w && *fh == h) {
            let Ok(mem) = SharedMemory::create(w * h * 4) else {
                return;
            };
            let Ok(handle) = mem.share() else {
                return;
            };
            let args = vec![
                Wire::Int(id),
                Wire::Shm(handle, mem.len() as u64),
                Wire::Int(w as i64),
                Wire::Int(h as i64),
            ];
            if self.looper.call(&mut self.inbox, self.conn, ROOT, "attach", args).is_err() {
                return;
            }
            shown.frame = Some((mem, w, h));
            // New memory: all of it.
            part = None;
        }
        let Some((mem, _, _)) = shown.frame.as_mut() else {
            return;
        };
        let bytes = mem.as_mut_slice();
        // The display server reads the alpha byte as meaningless, so the
        // pixels go as they are, a row of them at once.
        let (x, y, cw, ch) = part.map(|a| a.rect()).unwrap_or((0, 0, w, h));
        for row in y..(y + ch).min(h) {
            let from = &pixels[row * w + x..row * w + x + cw];
            let into = &mut bytes[(row * w + x) * 4..(row * w + x + cw) * 4];
            for (d, p) in into.chunks_exact_mut(4).zip(from) {
                d.copy_from_slice(&p.to_le_bytes());
            }
        }
        let mut args = vec![Wire::Int(id)];
        if part.is_some() {
            args.extend([x, y, cw, ch].map(|n| Wire::Int(n as i64)));
        }
        let _ = self.looper.call(&mut self.inbox, self.conn, ROOT, "commit", args);
    }

    /// What the display server's chip can do for apps drawing on theirs:
    /// whether it takes their buffers, and its OpenGL version (major,
    /// minor, ES or not). None from a server that does not say.
    pub fn gpu(&mut self) -> Option<(bool, u32, u32, bool)> {
        let reply = self.looper.call(&mut self.inbox, self.conn, ROOT, "gpu", Vec::new()).ok()?;
        match reply.as_slice() {
            [Wire::Bool(imports), major, minor, Wire::Bool(es)] => {
                Some((*imports, int(major)? as u32, int(minor)? as u32, *es))
            }
            _ => None,
        }
    }

    /// Give window `key` the app's GPU buffers (`w`×`h` each) to show its
    /// frames from, uncopied: false where the server will not take them.
    pub fn attach_shared(&mut self, key: u64, w: usize, h: usize, buffers: &[Dmabuf]) -> bool {
        let Some(shown) = self.windows.get(&key) else {
            return false;
        };
        let mut args = vec![Wire::Int(shown.id), Wire::Int(w as i64), Wire::Int(h as i64)];
        for buffer in buffers {
            let (Some(fd), Some(stride), Some(offset)) =
                (buffer.handles().next(), buffer.strides().next(), buffer.offsets().next())
            else {
                return false;
            };
            let Ok(fd) = fd.try_clone_to_owned() else {
                return false;
            };
            let format = buffer.format();
            args.extend([
                Wire::Fd(fd),
                Wire::Int(format.code as u32 as i64),
                Wire::Int(i64::from(stride)),
                Wire::Int(i64::from(offset)),
                Wire::Int(u64::from(format.modifier) as i64),
            ]);
        }
        self.looper.call(&mut self.inbox, self.conn, ROOT, "attachShared", args).is_ok()
    }

    /// Show the frame in buffer `index` of those attached: false where the
    /// server could not.
    pub fn commit_shared(&mut self, key: u64, index: usize, w: usize, h: usize) -> bool {
        let Some(shown) = self.windows.get(&key) else {
            return false;
        };
        let args = vec![Wire::Int(shown.id), Wire::Int(index as i64), Wire::Int(w as i64), Wire::Int(h as i64)];
        self.looper.call(&mut self.inbox, self.conn, ROOT, "commitShared", args).is_ok()
    }

    /// Window `key`'s number at the display server.
    pub fn id(&self, key: u64) -> Option<i64> {
        self.windows.get(&key).map(|shown| shown.id)
    }

    /// Keep the alpha of window `key`'s frames, `w`×`h`: a menu's round
    /// corners and shadow. What the display server calls glass, all of it.
    pub fn see_through(&mut self, key: u64, (w, h): (usize, usize)) {
        let all = Vec::from([0, 0, w as i64, h as i64].map(Wire::Int));
        self.tell(key, "setGlass", vec![Wire::List(vec![Wire::List(all)])]);
    }

    /// Where window `key` is on the screen, from the window manager
    /// (`saule.wm`): None from one that does not say, whose menus are drawn
    /// in the window they belong to.
    pub fn place(&mut self, key: u64) -> Option<Place> {
        let id = self.id(key).filter(|_| self.places != Some(false))?;
        let wm = self.looper.connect("saule.wm").ok()?;
        let reply = self.looper.call(&mut self.inbox, wm, ROOT, "windowPlace", vec![Wire::Int(id)]);
        self.looper.close(wm);
        match &reply {
            Ok(_) => self.places = Some(true),
            Err(CallError::Remote(_)) => self.places = Some(false),
            Err(_) => {}
        }
        let Some(Wire::List(said)) = reply.ok()?.into_iter().next() else {
            return None;
        };
        let said: Vec<i32> = said.iter().filter_map(int).filter_map(|n| i32::try_from(n).ok()).collect();
        let [x, y, x0, y0, x1, y1] = said[..] else {
            return None;
        };
        Some(Place { at: (x, y), room: Area { x0, y0, x1, y1 } })
    }

    /// Whether the window manager shows windows that belong to others:
    /// menus, an app's own pointer. Asked about window `key` once.
    pub fn places(&mut self, key: u64) -> bool {
        if self.places.is_none() {
            self.place(key);
        }
        self.places == Some(true)
    }

    /// Listen to the window manager for what is of no window, and follow
    /// the files carried over those here; asked as one is opened.
    pub fn follow(&mut self) {
        if self.wm.is_some_and(|wm| self.looper.is_open(wm)) {
            return;
        }
        let Ok(wm) = self.looper.connect("saule.wm") else {
            return;
        };
        self.wm = Some(wm);
        let events = Wire::Object(ObjRef::Local { key: WM_KEY, interface: "WmAppEvents".into() });
        for (method, args) in [("listen", vec![events]), ("followDrags", Vec::new())] {
            let _ = self.looper.call(&mut self.inbox, wm, ROOT, method, args);
        }
    }

    pub fn take_drags(&mut self) -> Vec<Drags> {
        std::mem::take(&mut self.inbox.drags)
    }

    fn tell_wm(&mut self, method: &str, args: Vec<Wire>) {
        self.follow();
        if let Some(wm) = self.wm {
            let _ = self.looper.send(wm, ROOT, method, args);
        }
    }

    /// Files are dragged out of a window here: the window manager carries
    /// them, called `label`.
    pub fn start_drag(&mut self, paths: Vec<String>, label: &str) {
        let paths = paths.into_iter().map(Wire::Str).collect();
        self.tell_wm("startDrag", vec![Wire::List(paths), Wire::Str(label.into())]);
    }

    /// What letting go of the files carried would do where they are: the app
    /// there shows the place itself.
    pub fn drag_says(&mut self, how: &str) {
        self.tell_wm("dragSays", vec![Wire::Str(how.into()), Wire::Bool(true)]);
    }

    /// What became of the files let go over a window here.
    pub fn drag_done(&mut self, how: &str) {
        self.tell_wm("dragDone", vec![Wire::Str(how.into())]);
    }

    /// `text`, being copied, is a password: left out of the window manager's
    /// clipboard history.
    pub fn copied_secret(&mut self, text: &str) {
        self.tell_wm("copiedSecret", vec![Wire::Str(text.into())]);
    }

    /// Copied in the Linux app `app`: a "picture", a file at `path`, or
    /// "files", `words` being their paths, a line each.
    pub fn copied(&mut self, kind: &str, path: &str, words: &str, app: &str) {
        self.tell_wm("copied", Vec::from([kind, path, words, app].map(|s| Wire::Str(s.into()))));
    }

    /// The file of the picture chosen in the clipboard history last, while
    /// nothing was copied since.
    pub fn copy_chosen(&mut self) -> Option<std::path::PathBuf> {
        self.follow();
        let reply = self.looper.call(&mut self.inbox, self.wm?, ROOT, "copyChosen", Vec::new()).ok()?;
        match reply.into_iter().next() {
            Some(Wire::Str(path)) if !path.is_empty() => Some(path.into()),
            _ => None,
        }
    }

    /// Whether the window manager shows apps' items in the bar: those that
    /// place menus do.
    pub fn has_status(&mut self) -> bool {
        if self.places.is_none() {
            let Ok(wm) = self.looper.connect("saule.wm") else {
                return false;
            };
            let reply = self.looper.call(&mut self.inbox, wm, ROOT, "windowPlace", vec![Wire::Int(0)]);
            self.looper.close(wm);
            self.places = match reply {
                Ok(_) => Some(true),
                Err(CallError::Remote(_)) => Some(false),
                Err(_) => None,
            };
        }
        self.places == Some(true)
    }

    /// Open a menu under the item in the bar that is window `key`: a line
    /// each, its id (none for a rule), its title, and whether it can be
    /// chosen and is ticked.
    pub fn status_menu(&mut self, key: u64, title: &str, lines: Vec<(String, String, bool, bool)>) {
        let Some(id) = self.id(key) else {
            return;
        };
        let record = |class: &str, fields: Vec<(&str, Wire)>| Wire::Record {
            class: class.into(),
            fields: fields.into_iter().map(|(name, value)| (name.to_string(), value)).collect(),
        };
        let items = lines.into_iter().map(|(id, title, enabled, checked)| {
            record("BarMenuItem", vec![
                ("id", Wire::Str(id)),
                ("title", Wire::Str(title)),
                ("keys", Wire::Str(String::new())),
                ("enabled", Wire::Bool(enabled)),
                ("checked", Wire::Bool(checked)),
                ("within", Wire::Str(String::new())),
            ])
        });
        let menu = record("BarMenu", vec![("title", Wire::Str(title.into())), ("items", Wire::List(items.collect()))]);
        if let Ok(wm) = self.looper.connect("saule.wm") {
            let _ = self.looper.call(&mut self.inbox, wm, ROOT, "statusMenu", vec![Wire::Int(id), menu]);
            self.looper.close(wm);
        }
    }

    /// Ask the window manager to bring window `key` to the front.
    pub fn activate(&mut self, key: u64) {
        if let Some(id) = self.id(key) {
            self.ask("activateWindow", Wire::Int(id));
        }
    }

    /// Ask the window manager for what `keep` is of, for `seconds` more; 0
    /// as it ends.
    pub fn keep_awake(&mut self, keep: &Keep, seconds: i64) {
        self.follow();
        let Some(wm) = self.wm else {
            return;
        };
        let what = if keep.what == What::Display { "display" } else { "system" };
        let args = vec![Wire::Str(keep.who.clone()), Wire::Str(what.into()), Wire::Int(seconds)];
        let said = self.looper.call(&mut self.inbox, wm, ROOT, "keepAwake", args);
        // One before it had both in one.
        if matches!(said, Err(CallError::Remote(_))) && keep.what == What::Display {
            self.ask("stayAwake", Wire::Int(seconds));
        }
    }

    /// `method` asked of the window manager (`saule.wm`): one that has no
    /// such call does nothing.
    fn ask(&mut self, method: &str, with: Wire) {
        if let Ok(wm) = self.looper.connect("saule.wm") {
            let _ = self.looper.call(&mut self.inbox, wm, ROOT, method, vec![with]);
            self.looper.close(wm);
        }
    }

    /// Say whether a text field in window `key` has the keyboard.
    pub fn set_text_input(&mut self, key: u64, on: bool) {
        self.tell(key, "setTextInput", vec![Wire::Bool(on)]);
    }

    pub fn set_title(&mut self, key: u64, title: &str) {
        self.tell(key, "setTitle", vec![Wire::Str(title.to_string())]);
    }

    /// Say what app window `key` is: its desktop entry and its name, a
    /// tab between, so that the window manager puts it with that app (in
    /// the Dock, the app menu) and not with this bridge.
    pub fn set_app(&mut self, key: u64, entry: &str, name: &str) {
        self.tell(key, "setApp", vec![Wire::Str(format!("{entry}\t{name}"))]);
    }

    /// Ask for window `key` to fill the screen, or to be shown as before:
    /// what an app asks for with xdg_toplevel's set_fullscreen (a video, a
    /// browser's F11).
    pub fn set_fullscreen(&mut self, key: u64, on: bool) {
        self.tell(key, "setFullscreen", vec![Wire::Bool(on)]);
    }

    /// Say whether window `key`'s app draws its whole frame, its own
    /// buttons among it: the window manager then draws none of its own.
    pub fn set_own_frame(&mut self, key: u64, on: bool) {
        self.tell(key, "setOwnFrame", vec![Wire::Bool(on)]);
    }

    /// Say how high the bar window `key`'s app draws is, in points, which
    /// the window manager's buttons stand in; 0 for no buttons.
    pub fn set_title_bar(&mut self, key: u64, height: i32) {
        self.tell(key, "setTitleBar", vec![Wire::Float(f64::from(height))]);
    }

    /// Window `key`'s own bar was double-clicked: what Settings says of a
    /// title bar's.
    pub fn title_action(&mut self, key: u64) {
        self.tell(key, "titleAction", Vec::new());
    }

    /// Window `key`'s own minimise button was pressed.
    pub fn minimise(&mut self, key: u64) {
        self.tell(key, "minimise", Vec::new());
    }

    /// Window `key`'s own maximise button was pressed (or its title bar
    /// double-clicked): zoomed, or back.
    pub fn zoom(&mut self, key: u64) {
        self.tell(key, "zoom", Vec::new());
    }

    /// Window `key`'s own title bar was pressed to drag: moved with the
    /// pointer until the button is let go.
    pub fn start_move(&mut self, key: u64) {
        self.tell(key, "startMove", Vec::new());
    }

    pub fn set_cursor(&mut self, key: u64, name: &str) {
        self.tell(key, "setCursor", vec![Wire::Str(name.to_string())]);
    }

    /// Window `key`'s app wants the pointer held in place while the window
    /// has the keyboard, and told how it would have moved; or no longer.
    pub fn hold_pointer(&mut self, key: u64, on: bool) {
        self.tell(key, "holdPointer", vec![Wire::Bool(on)]);
    }

    pub fn close(&mut self, key: u64) {
        self.tell(key, "close", Vec::new());
        self.windows.remove(&key);
    }

    /// The keyboard layouts the window manager types with, by XKB's names
    /// ("lt,us"), from its settings (`saule.wm`); else the one the system
    /// was installed with; else none ("").
    pub fn layouts(&mut self) -> String {
        let asked = self.ask_wm("options").and_then(|fields| {
            fields.into_iter().find_map(|(name, value)| match (name.as_str(), value) {
                ("keyboardLayouts", Wire::Str(text)) if !text.trim().is_empty() => Some(text),
                _ => None,
            })
        });
        asked
            .or_else(|| std::fs::read_to_string("/data/system/keyboard").ok())
            .map(|text| text.trim().to_string())
            .unwrap_or_default()
    }

    /// The screen's size in its own pixels, which windows' sizes are in
    /// too, from the window manager (`saule.wm`), and how many of them a
    /// point is, which is what a new window is asked for in. None where it
    /// does not say.
    pub fn screen(&mut self) -> Option<((i32, i32), f64)> {
        let fields = self.ask_wm("about")?;
        let side = |wanted: &str| {
            let (_, value) = fields.iter().find(|(name, _)| name == wanted)?;
            int(value).and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 0)
        };
        // Said by none of the window managers before it was asked for here:
        // one point a pixel.
        let scale = fields.iter().find(|(name, _)| name == "screenScale").and_then(|(_, value)| float(value));
        Some(((side("screenWidth")?, side("screenHeight")?), scale.filter(|s| *s > 0.0).unwrap_or(1.0)))
    }

    /// The record the window manager's own service answers `method` with,
    /// by field.
    fn ask_wm(&mut self, method: &str) -> Option<Vec<(String, Wire)>> {
        let wm = self.looper.connect("saule.wm").ok()?;
        let reply = self.looper.call(&mut self.inbox, wm, ROOT, method, Vec::new()).ok();
        self.looper.close(wm);
        match reply?.into_iter().next() {
            Some(Wire::Record { fields, .. }) => Some(fields),
            _ => None,
        }
    }

    /// The display server's clipboard: what every Saule app copied last.
    pub fn clipboard(&mut self) -> String {
        match self.looper.call(&mut self.inbox, self.conn, ROOT, "getClipboard", Vec::new()) {
            Ok(reply) => match reply.into_iter().next() {
                Some(Wire::Str(text)) => text,
                _ => String::new(),
            },
            Err(_) => String::new(),
        }
    }

    pub fn set_clipboard(&mut self, text: &str) {
        let _ = self
            .looper
            .send(self.conn, ROOT, "setClipboard", vec![Wire::Str(text.to_string())]);
    }

    fn tell(&mut self, key: u64, method: &str, mut args: Vec<Wire>) {
        let Some(shown) = self.windows.get(&key) else {
            return;
        };
        args.insert(0, Wire::Int(shown.id));
        if self.looper.send(self.conn, ROOT, method, args) == Err(CallError::Disconnected) {
            self.inbox.gone = true;
        }
    }
}

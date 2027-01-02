//! Command+Q: an app ends, its item in the bar with it, and one that asks
//! or answers is not stopped. The app is a process of its own, this program
//! again (`the_app`), being told to end as an app is.

mod x11;
mod wl;
#[allow(dead_code)]
#[path = "../src/body.rs"]
mod body;
#[allow(dead_code)]
#[path = "../src/apart.rs"]
mod apart;
#[allow(dead_code)]
#[path = "../src/media.rs"]
mod media;
mod item;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use saule_ipc::Wire;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Connection;
use wayland_protocols::xdg::shell::client::{xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel};
use wl::{turn, Client, Told};
use x11::Bridge;

/// The colour of a small question in a window.
const SMALL: u32 = 0xff40_4040;

static ENDED: AtomicBool = AtomicBool::new(false);

extern "C" fn told_to_end(_: i32) {
    ENDED.store(true, Ordering::SeqCst);
}

/// The app: what it does is in `APP_DOES`, and what it is told goes into
/// `APP_LOG`, a line each.
#[test]
#[ignore = "run by the others, as their app"]
fn the_app() {
    let Ok(does) = std::env::var("APP_DOES") else {
        return;
    };
    let does = |what: &str| does.split(' ').any(|each| each == what);
    let log = |line: &str| {
        use std::io::Write;
        let mut file = std::fs::File::options().append(true).create(true).open(std::env::var("APP_LOG").unwrap()).unwrap();
        writeln!(file, "{line}").unwrap();
    };
    // SAFETY: the handler only sets a flag.
    unsafe { libc::signal(libc::SIGTERM, told_to_end as extern "C" fn(i32) as libc::sighandler_t) };
    if does("item") {
        let (send, heard) = channel();
        let (change, changed) = channel();
        let address = std::env::var("APP_BUS").unwrap();
        std::thread::spawn(move || item::chat(&address, send, changed));
        // Kept, for the item to be.
        std::mem::forget((heard, change));
    }
    let connection = Connection::connect_to_env().unwrap();
    let mut queue = connection.new_event_queue::<Client>();
    connection.display().get_registry(&queue.handle(), ());
    let mut client = Client::default();
    while client.shell.is_none() || client.compositor.is_none() || client.shm.is_none() || client.pointer.is_none() {
        turn(&connection, &mut queue, &mut client);
    }
    let handle = queue.handle();
    let window = |client: &Client, title: &str, over: Option<&XdgToplevel>| -> (WlSurface, XdgSurface, XdgToplevel) {
        let surface = client.compositor.as_ref().unwrap().create_surface(&handle, ());
        let shell = client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
        let toplevel = shell.get_toplevel(&handle, ());
        toplevel.set_title(title.into());
        toplevel.set_parent(over);
        surface.commit();
        (surface, shell, toplevel)
    };
    let mut windows = vec![window(&client, "Notes", None)];
    if does("two") {
        windows.push(window(&client, "More Notes", None));
    }
    let mut question: Option<((WlSurface, XdgSurface, XdgToplevel), Instant)> = None;
    let mut asked = false;
    let paint = |client: &Client, surface: &WlSurface, colour: u32| {
        let (w, h) = (200, 100);
        // A question of a few words, in the middle.
        let (x, y, wide, high) = if colour == SMALL { (80, 40, 40, 20) } else { (0, 0, w, h) };
        let pool = {
            use std::io::Write;
            use std::os::fd::{AsFd, FromRawFd, OwnedFd};
            // SAFETY: a plain system call; the descriptor is new and ours.
            let memory = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"picture".as_ptr(), 0)) };
            let mut file = std::fs::File::from(memory);
            file.write_all(&colour.to_le_bytes().repeat((w * h) as usize)).unwrap();
            client.shm.as_ref().unwrap().create_pool(file.as_fd(), w * h * 4, &handle, ())
        };
        let buffer = pool.create_buffer(0, w, h, w * 4, wayland_client::protocol::wl_shm::Format::Argb8888, &handle, ());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(x, y, wide, high);
        surface.commit();
    };
    let since = Instant::now();
    let mut drawn = 0;
    let mut worked = false;
    let mut moved = Instant::now();
    if does("helper") {
        let helper = Command::new("sleep").arg("60").spawn().unwrap();
        log(&helper.id().to_string());
    }
    while since.elapsed() < Duration::from_secs(40) {
        turn(&connection, &mut queue, &mut client);
        std::thread::sleep(Duration::from_millis(10));
        let all: Vec<&WlSurface> = windows.iter().chain(question.as_ref().map(|(w, _)| w)).map(|w| &w.0).collect();
        if client.told != (0, 0) && drawn != all.len() {
            drawn = all.len();
            all.iter().for_each(|surface| paint(&client, surface, 0xffff_ffff));
        }
        for event in std::mem::take(&mut client.events) {
            if event == Told::Key(16, true) {
                log("ctrl+q");
                if does("dims") {
                    paint(&client, &windows[0].0, 0xff80_8080);
                }
            }
        }
        if does("busy") && !worked && drawn > 0 && since.elapsed() > Duration::from_secs(2) {
            worked = true;
            log("busy");
            std::thread::sleep(Duration::from_secs(8));
        }
        if does("moves") && drawn > 0 && moved.elapsed() > Duration::from_millis(200) {
            moved = Instant::now();
            paint(&client, &windows[0].0, 0xff00_0000 | since.elapsed().as_millis() as u32);
        }
        if std::mem::take(&mut client.closes) > 0 {
            log("close");
            if does("asks-small") {
                paint(&client, &windows[0].0, SMALL);
            } else if does("asks-inside") {
                paint(&client, &windows[0].0, 0xff80_8080);
            } else if does("ignores") || does("moves") {
                continue;
            } else if does("asks") && !asked {
                asked = true;
                question = Some((window(&client, "Save?", Some(&windows[0].2)), Instant::now()));
            } else {
                for (surface, shell, toplevel) in windows.drain(..) {
                    toplevel.destroy();
                    shell.destroy();
                    surface.destroy();
                }
                drawn = 0;
            }
        }
        // Answered: not to quit.
        if question.as_ref().is_some_and(|(_, when)| when.elapsed() > Duration::from_secs(1)) {
            let (surface, shell, toplevel) = question.take().unwrap().0;
            toplevel.destroy();
            shell.destroy();
            surface.destroy();
            drawn -= 1;
            log("kept");
        }
        if ENDED.swap(false, Ordering::SeqCst) {
            log("told to end");
            if does("asks-at-the-end") {
                windows.push(window(&client, "Save?", None));
            } else if does("hangs") {
                std::thread::sleep(Duration::from_secs(40));
            } else if !does("goes-on") {
                return;
            }
        }
    }
}

struct Running {
    bridge: Bridge,
    app: Child,
    log: PathBuf,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.app.kill();
        let _ = self.app.wait();
    }
}

impl Running {
    /// The app open, its `windows` shown and the last one in front.
    fn start(test: &str, does: &str) -> Option<Running> {
        let mut bridge = Bridge::start(test, (1920, 1080))?;
        bridge.desk.place = Some([0, 0, 0, 0, 1920, 1080]);
        let log = bridge.folder.join("app.log");
        let app = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "the_app", "--ignored"])
            .env("APP_DOES", does)
            .env("APP_LOG", &log)
            .env("APP_BUS", format!("unix:path={}/bus", bridge.folder.display()))
            .env("XDG_RUNTIME_DIR", &bridge.folder)
            .env("WAYLAND_DISPLAY", "wayland-0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut running = Running { bridge, app, log };
        let (windows, items) = (1 + usize::from(does.contains("two")), usize::from(does.contains("item")));
        running.bridge.until("its windows", |bridge| {
            for id in Running::shown(bridge, false) {
                if bridge.desk.windows[&id].frames == 0 {
                    bridge.say(id, "configure", vec![Wire::Int(200), Wire::Int(100)]);
                }
            }
            let ready = Running::shown(bridge, false).iter().filter(|id| bridge.desk.windows[id].frames > 0).count();
            (ready == windows && Running::shown(bridge, true).len() == items).then_some(())
        });
        let front = running.windows()[0];
        running.bridge.say(front, "focus", vec![Wire::Bool(true)]);
        running.rest(0.3);
        Some(running)
    }

    fn shown(bridge: &Bridge, items: bool) -> Vec<i64> {
        let windows = bridge.desk.windows.iter().filter(|(_, shown)| shown.title.starts_with("\tstatus\t") == items);
        let mut ids: Vec<i64> = windows.map(|(id, _)| *id).collect();
        ids.sort();
        ids
    }

    fn windows(&self) -> Vec<i64> {
        Running::shown(&self.bridge, false)
    }

    fn quit(&mut self) {
        let front = self.windows()[0];
        for (key, down) in [("lgui", true), ("q", true), ("q", false), ("lgui", false)] {
            self.bridge.say(front, "key", vec![Wire::Str(key.into()), Wire::Bool(down)]);
        }
    }

    fn rest(&mut self, seconds: f64) {
        let since = Instant::now();
        while since.elapsed().as_secs_f64() < seconds {
            self.bridge.serve();
        }
    }

    fn heard(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(String::from).collect()
    }

    fn over(&mut self) -> bool {
        self.app.try_wait().unwrap().is_some()
    }

    /// Served until the app has ended, `within` seconds at most.
    fn ends(&mut self, within: f64) {
        let since = Instant::now();
        while !self.over() {
            assert!(since.elapsed().as_secs_f64() < within, "it goes on, having heard {:?}", self.heard());
            self.bridge.serve();
        }
    }
}

#[test]
fn an_app_with_an_item_in_the_bar_ends_with_it() {
    let Some(mut app) = Running::start("quit-item", "item") else {
        return;
    };
    app.quit();
    app.ends(5.0);
    assert_eq!(app.heard(), ["close", "told to end"]);
    app.bridge.until("its item gone", |bridge| bridge.desk.windows.is_empty().then_some(()));
}

#[test]
fn closed_by_its_button_it_stays_in_the_bar() {
    let Some(mut app) = Running::start("quit-close", "item") else {
        return;
    };
    let front = app.windows()[0];
    app.bridge.say(front, "close", Vec::new());
    app.rest(6.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close"]);
    assert_eq!(Running::shown(&app.bridge, true).len(), 1);
}

#[test]
fn an_answer_that_keeps_it_open_counts() {
    let Some(mut app) = Running::start("quit-asks", "item asks") else {
        return;
    };
    app.quit();
    app.rest(5.5);
    assert_eq!(app.heard(), ["close", "kept"]);
    assert_eq!(app.windows().len(), 1);
    // Closed later, it is only closed.
    let front = app.windows()[0];
    app.bridge.say(front, "close", Vec::new());
    app.rest(4.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close", "kept", "close"]);
}

#[test]
fn one_that_asks_as_it_ends_is_let_ask() {
    let Some(mut app) = Running::start("quit-late", "item asks-at-the-end") else {
        return;
    };
    app.quit();
    app.rest(12.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close", "told to end"]);
    assert_eq!(app.windows().len(), 1);
}

#[test]
fn one_that_goes_on_and_answers_is_left() {
    let Some(mut app) = Running::start("quit-left", "item goes-on") else {
        return;
    };
    app.quit();
    app.rest(14.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close", "told to end"]);
}

#[test]
fn one_that_answers_nothing_is_stopped() {
    let Some(mut app) = Running::start("quit-hangs", "hangs") else {
        return;
    };
    app.quit();
    app.ends(16.0);
    assert_eq!(app.heard(), ["close", "told to end"]);
}

#[test]
fn several_windows_are_its_own_to_close_first() {
    let Some(mut app) = Running::start("quit-two", "two item") else {
        return;
    };
    app.quit();
    app.rest(1.5);
    assert_eq!(app.heard(), ["ctrl+q"]);
    assert_eq!(app.windows().len(), 2);
    // It knows no such key.
    app.ends(8.0);
    assert_eq!(app.heard(), ["ctrl+q", "close", "told to end"]);
}

#[test]
fn a_question_in_its_window_is_not_closed() {
    let Some(mut app) = Running::start("quit-dims", "two dims") else {
        return;
    };
    app.quit();
    app.rest(5.0);
    assert_eq!(app.heard(), ["ctrl+q"]);
    assert_eq!(app.windows().len(), 2);
}

#[test]
fn one_that_keeps_its_window_and_asks_nothing_ends() {
    // And one that draws all the time, as a sign-in with a turning wheel.
    for does in ["ignores helper", "moves helper"] {
        let Some(mut app) = Running::start("quit-ignores", does) else {
            return;
        };
        app.quit();
        app.rest(4.0);
        assert!(!app.over(), "it had no time to ask");
        app.ends(6.0);
        let heard = app.heard();
        assert_eq!(heard[1..], ["close", "told to end"]);
        // What it had started goes with it.
        let helper = PathBuf::from(format!("/proc/{}/cmdline", heard[0]));
        app.bridge.until("its helper gone", |_| {
            std::fs::read(&helper).map_or(true, |said| said.is_empty()).then_some(())
        });
    }
}

#[test]
fn one_that_asks_in_its_own_window_is_left_to() {
    let Some(mut app) = Running::start("quit-inside", "asks-inside item") else {
        return;
    };
    app.quit();
    app.rest(9.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close"]);
    assert_eq!(app.windows().len(), 1);
}

#[test]
fn a_small_question_in_a_large_window_is_one() {
    let Some(mut app) = Running::start("quit-small", "asks-small") else {
        return;
    };
    app.quit();
    app.rest(8.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["close"]);
}

#[test]
fn a_busy_one_has_its_time_to_ask_once_it_reads_that_it_is_to_close() {
    let Some(mut app) = Running::start("quit-busy", "busy asks") else {
        return;
    };
    while app.heard().is_empty() {
        app.rest(0.1);
    }
    app.quit();
    app.rest(11.0);
    assert!(!app.over());
    assert_eq!(app.heard(), ["busy", "close", "kept"]);
}

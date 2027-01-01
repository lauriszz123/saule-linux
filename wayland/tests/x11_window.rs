//! What an X11 app says of its window, kept: how it is to have the keyboard,
//! and whether its size is its own (TLauncher, #162 and #163).

mod x11;

use saule_ipc::Wire;
use x11::{App, Bridge};
use x11rb::connection::Connection;
use x11rb::properties::{WmHints, WmSizeHints};
use x11rb::protocol::xproto::{AtomEnum, ConfigureWindowAux, ConnectionExt, CreateWindowAux, InputFocus, PropMode, WindowClass};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

fn atom(app: &App, name: &str) -> u32 {
    app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
}

fn with_keyboard(app: &App) -> u32 {
    app.x.get_input_focus().unwrap().reply().unwrap().focus
}

/// A window as Java's are: not to be given the keyboard, but offered it.
fn as_java(bridge: &mut Bridge) -> (App, i64) {
    App::open_as(bridge, (640, 400), |x, window| {
        let atom = |name: &[u8]| x.intern_atom(false, name).unwrap().reply().unwrap().atom;
        WmHints { input: Some(false), ..WmHints::new() }.set(x, window).unwrap();
        let (protocols, take) = (atom(b"WM_PROTOCOLS"), atom(b"WM_TAKE_FOCUS"));
        x.change_property32(PropMode::REPLACE, window, protocols, AtomEnum::ATOM, &[take]).unwrap();
    })
}

#[test]
fn an_app_offered_the_keyboard_keeps_it_where_it_put_it() {
    let Some(mut bridge) = Bridge::start("offered", (1920, 1080)) else {
        return;
    };
    let (app, id) = as_java(&mut bridge);
    let take = atom(&app, "WM_TAKE_FOCUS");
    // The window of its own that Java has the keyboard on.
    let own = app.x.generate_id().unwrap();
    app.x.create_window(0, own, app.window, -1, -1, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).unwrap();
    app.x.map_window(own).unwrap();
    app.x.flush().unwrap();

    // Said more than once, as when a window is clicked: offered each time,
    // and never put on the outer window.
    for _ in 0..2 {
        bridge.say(id, "focus", vec![Wire::Bool(true)]);
        bridge.until("the offer", |_| match app.x.poll_for_event() {
            Ok(Some(Event::ClientMessage(e))) if e.data.as_data32()[0] == take => Some(()),
            _ => None,
        });
        assert_ne!(with_keyboard(&app), app.window);
        app.x.set_input_focus(InputFocus::PARENT, own, x11rb::CURRENT_TIME).unwrap();
        for _ in 0..20 {
            bridge.serve();
            assert_eq!(with_keyboard(&app), own);
        }
    }

    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    bridge.until("the keyboard gone", |_| (with_keyboard(&app) == x11rb::NONE).then_some(()));
}

#[test]
fn an_app_that_asks_for_nothing_is_given_the_keyboard() {
    let Some(mut bridge) = Bridge::start("given", (1920, 1080)) else {
        return;
    };
    let (first, one) = App::open(&mut bridge, (640, 400));
    bridge.until("the keyboard", |_| (with_keyboard(&first) == first.window).then_some(()));

    // Another window's now: the first told so after it changes nothing.
    let (second, _) = App::open(&mut bridge, (300, 200));
    bridge.say(one, "focus", vec![Wire::Bool(false)]);
    bridge.until("the keyboard", |_| (with_keyboard(&second) == second.window).then_some(()));
    for _ in 0..20 {
        bridge.serve();
        assert_eq!(with_keyboard(&second), second.window);
    }
}

/// Said of a window: the least and the most it may be, None for no limit.
fn sized(least: Option<(i32, i32)>, most: Option<(i32, i32)>) -> impl Fn(&RustConnection, u32) {
    move |x, window| {
        let hints = WmSizeHints { min_size: least, max_size: most, ..WmSizeHints::new() };
        hints.set_normal_hints(x, window).unwrap();
    }
}

fn fixed(size: (i32, i32)) -> impl Fn(&RustConnection, u32) {
    sized(Some(size), Some(size))
}

#[test]
fn a_window_of_a_fixed_size_is_not_resizable() {
    let Some(mut bridge) = Bridge::start("fixed", (1920, 1080)) else {
        return;
    };
    // TLauncher's loading screen.
    let (_loading, id) = App::open_as(&mut bridge, (240, 114), fixed((240, 114)));
    assert!(!bridge.desk.windows[&id].resizable);
    let (_least, id) = App::open_as(&mut bridge, (640, 400), sized(Some((320, 200)), None));
    assert!(bridge.desk.windows[&id].resizable);
    let (_plain, id) = App::open(&mut bridge, (640, 400));
    assert!(bridge.desk.windows[&id].resizable);
}

#[test]
fn a_window_of_a_fixed_size_has_its_own_pixels_at_any_scale() {
    let Some(mut bridge) = Bridge::start("scaled", (1920, 1080)) else {
        return;
    };
    bridge.desk.scale = 1.25;
    let (app, id) = App::open_as(&mut bridge, (242, 113), fixed((242, 113)));
    // In points, and given back in pixels as the window manager does.
    let (w, h) = bridge.desk.windows[&id].size;
    assert_eq!((w, h), (194, 90));
    let pixels = |points: i64| (points as f64 * 1.25 + 0.5).floor() as i64;
    assert_ne!((pixels(w), pixels(h)), (242, 113));
    bridge.say(id, "configure", vec![Wire::Int(pixels(w)), Wire::Int(pixels(h))]);
    for _ in 0..20 {
        bridge.serve();
        assert_eq!(app.size(), (242, 113));
    }
    // The whole screen is another matter.
    bridge.say(id, "configure", vec![Wire::Int(1920), Wire::Int(1080)]);
    bridge.until("the screen's size", |_| (app.size() == (1920, 1080)).then_some(()));
}

#[test]
fn an_app_that_changes_the_size_it_fixed_is_shown_at_the_new_one() {
    let Some(mut bridge) = Bridge::start("changed", (1920, 1080)) else {
        return;
    };
    let (app, one) = App::open_as(&mut bridge, (240, 114), fixed((240, 114)));
    let resize = |size: (u16, u16)| {
        let to = ConfigureWindowAux::new().width(u32::from(size.0)).height(u32::from(size.1));
        app.x.configure_window(app.window, &to).unwrap();
        app.x.flush().unwrap();
    };
    fixed((1050, 655))(&app.x, app.window);
    resize((1050, 655));
    let two = bridge.until("the larger window", |bridge| {
        bridge.desk.windows.iter().find(|(_, w)| w.size == (1050, 655)).map(|(id, _)| *id)
    });
    assert!(!bridge.desk.windows[&two].resizable);
    bridge.until("the one before closed", |bridge| (!bridge.desk.windows.contains_key(&one)).then_some(()));
    bridge.until("the size", |_| (app.size() == (1050, 655)).then_some(()));
    // It is still the app's: clicked, it is told.
    bridge.say(two, "focus", vec![Wire::Bool(true)]);
    assert_eq!(app.clicked(&mut bridge, two, 1000, 640), [(1000, 640); 2]);

    // Its size let go of: a window as any other, sized from outside.
    sized(Some((320, 200)), None)(&app.x, app.window);
    app.x.flush().unwrap();
    let three = bridge.until("a resizable window", |bridge| {
        bridge.desk.windows.iter().find(|(_, w)| w.resizable).map(|(id, _)| *id)
    });
    bridge.until("the one before closed", |bridge| (bridge.desk.windows.len() == 1).then_some(()));
    bridge.say(three, "configure", vec![Wire::Int(1280), Wire::Int(800)]);
    bridge.until("the size", |_| (app.size() == (1280, 800)).then_some(()));
    resize((300, 300));
    for _ in 0..20 {
        bridge.serve();
    }
    assert_eq!(app.size(), (1280, 800));
}

#[test]
fn xwayland_is_started_by_the_first_x11_app_and_again_once_it_has_gone() {
    let Some(mut bridge) = Bridge::start("server", (1920, 1080)) else {
        return;
    };
    let (app, id) = App::open(&mut bridge, (300, 200));
    // It crashes, as far as the bridge can tell: its last app but the
    // window manager is told to go, and then that.
    drop(app);
    bridge.until("the window closed", |bridge| (!bridge.desk.windows.contains_key(&id)).then_some(()));
    let x11 = bridge.server().unwrap();
    // SAFETY: the Xwayland this bridge started.
    unsafe { libc::kill(x11, libc::SIGKILL) };
    bridge.first = None;
    // The same display answers the next app.
    bridge.connect();
    let (app, id) = App::open(&mut bridge, (300, 200));
    assert_eq!(app.size(), (300, 200));
    let x11 = bridge.server().unwrap();

    // It stays for an app that has no window just now, and not for none.
    app.x.unmap_window(app.window).unwrap();
    app.x.flush().unwrap();
    bridge.until("the window closed", |bridge| (!bridge.desk.windows.contains_key(&id)).then_some(()));
    bridge.first = None;
    let since = std::time::Instant::now();
    while since.elapsed() < std::time::Duration::from_secs(3) {
        bridge.serve();
    }
    assert_eq!(bridge.server(), Some(x11));
    drop(app);
    bridge.until("Xwayland ended", |bridge| bridge.server().is_none().then_some(()));
}

#[test]
fn a_size_fixed_just_after_it_is_shown_is_the_windows() {
    let Some(mut bridge) = Bridge::start("fixed-late", (1920, 1080)) else {
        return;
    };
    // GTK 4's little windows: shown, given a size, and then fixed at theirs.
    let (app, one) = App::open(&mut bridge, (300, 223));
    bridge.say(one, "configure", vec![Wire::Int(1280), Wire::Int(800)]);
    bridge.until("the size given", |_| (app.size() == (1280, 800)).then_some(()));
    fixed((300, 223))(&app.x, app.window);
    app.x.flush().unwrap();
    let two = bridge.until("the little window", |bridge| {
        bridge.desk.windows.iter().find(|(_, w)| w.size == (300, 223) && !w.resizable).map(|(id, _)| *id)
    });
    bridge.until("the one before closed", |bridge| (!bridge.desk.windows.contains_key(&one)).then_some(()));
    bridge.until("the size", |_| (app.size() == (300, 223)).then_some(()));
    assert_eq!(bridge.desk.windows.keys().copied().collect::<Vec<_>>(), [two]);

    // One that fixes the size it was given stays as it is.
    let (other, three) = App::open(&mut bridge, (400, 300));
    fixed((400, 300))(&other.x, other.window);
    other.x.flush().unwrap();
    for _ in 0..30 {
        bridge.serve();
    }
    assert!(bridge.desk.windows.contains_key(&three) && bridge.desk.windows.len() == 2);
}

//! Whose frame a window has: the app's own bar with Saule's buttons over it,
//! Saule's whole title bar where the app's has no place for them, or none.

mod wl;
mod x11;

use std::time::Duration;

use saule_ipc::Wire;
use wl::App;
use x11::Bridge;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

const SIZE: (i32, i32) = (480, 300);
const WHITE: u32 = 0xFFFF_FFFF;

/// Its window drawn with the top left a GNOME app draws it with, its buttons
/// at the left, or from the right (`mirrored`).
fn draw_bar(app: &App, mirrored: bool) {
    let bar = resvg::tiny_skia::Pixmap::decode_png(include_bytes!("../src/frame/gnome.png")).unwrap();
    let (w, h) = (bar.width() as i32, bar.height() as i32);
    let mut bytes = vec![0xFF; (SIZE.0 * SIZE.1 * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let p = bar.pixel(x as u32, y as u32).unwrap();
            let to = if mirrored { SIZE.0 - 1 - x } else { x };
            let at = ((y * SIZE.0 + to) * 4) as usize;
            bytes[at..at + 4].copy_from_slice(&[p.blue(), p.green(), p.red(), 0xFF]);
        }
    }
    // Beside the picture, the bar goes on.
    for y in 0..h {
        for x in w..SIZE.0 - w {
            let from = ((y * SIZE.0 + if mirrored { SIZE.0 - w } else { w - 1 }) * 4) as usize;
            let at = ((y * SIZE.0 + x) * 4) as usize;
            bytes.copy_within(from..from + 4, at);
        }
    }
    app.surface.attach(Some(&app.buffer_of(SIZE, &bytes)), 0, 0);
    app.surface.damage_buffer(0, 0, SIZE.0, SIZE.1);
    app.surface.commit();
}

/// The bridge, told by the window manager's look that apps have their buttons
/// at `buttons`.
fn start(test: &str, buttons: &str) -> Option<Bridge> {
    let mut bridge = Bridge::start(test, (1920, 1080))?;
    look(&mut bridge, &format!("mode light\naccent 0.2 0.5 0.9\nbuttons {buttons}\n"), "Saule-light-");
    Some(bridge)
}

/// The look put in place, until apps' theme of it (`theme`) is.
fn look(bridge: &mut Bridge, text: &str, theme: &str) {
    std::fs::write(bridge.folder.join("look.new"), text).unwrap();
    std::fs::rename(bridge.folder.join("look.new"), bridge.folder.join("look")).unwrap();
    let themes = bridge.folder.join("home/.local/share/themes");
    bridge.until("the look", |_| {
        let mut there = std::fs::read_dir(&themes).ok()?.flatten();
        there.any(|e| e.file_name().to_string_lossy().starts_with(theme)).then_some(())
    });
}

/// What was asked of the frame of `app`'s window since this was last asked,
/// once `last` was.
fn asked(app: &mut App, bridge: &mut Bridge, last: &str) -> Vec<String> {
    let id = app.id;
    app.until(bridge, last, |_, bridge| bridge.desk.asked.iter().any(|(i, a)| *i == id && a == last).then_some(()));
    app.rest(bridge);
    std::mem::take(&mut bridge.desk.asked).into_iter().filter(|(i, _)| *i == id).map(|(_, a)| a).collect()
}

fn press(app: &mut App, bridge: &mut Bridge, y: f64) {
    bridge.say(app.id, "pointer", vec![Wire::Float(240.0), Wire::Float(y)]);
    for down in [true, false] {
        bridge.say(app.id, "button", vec![Wire::Int(1), Wire::Bool(down)]);
    }
    app.rest(bridge);
}

#[test]
fn saules_buttons_go_over_an_apps_own_bar() {
    let Some(mut bridge) = start("frame-buttons", "left") else {
        return;
    };
    let mut app = App::open(&mut bridge, SIZE, WHITE);
    // Nothing of its own yet, and nothing over it.
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame true"), ["setOwnFrame true"]);
    draw_bar(&app, false);
    let said = asked(&mut app, &mut bridge, "setTitleBar 44");
    assert!(said.len() == 2 && said[0].starts_with("cover 1"), "{said:?}");
    // A double click on that bar is what Settings says it is, and one in
    // the page the app's own zoom.
    press(&mut app, &mut bridge, 20.0);
    app.toplevel.set_maximized();
    assert_eq!(asked(&mut app, &mut bridge, "titleAction"), ["titleAction"]);
    press(&mut app, &mut bridge, 200.0);
    app.toplevel.set_maximized();
    assert_eq!(asked(&mut app, &mut bridge, "zoom"), ["zoom"]);
}

#[test]
fn an_app_with_no_place_for_them_has_a_whole_title_bar() {
    let Some(mut bridge) = start("frame-bar", "left") else {
        return;
    };
    let mut app = App::open_as(&mut bridge, SIZE, WHITE, |window| window.set_app_id("notes".into()));
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame false"), ["setOwnFrame true", "setOwnFrame false"]);
    // Known from then on: the next is not seen without.
    let mut next = App::open_as(&mut bridge, SIZE, WHITE, |window| window.set_app_id("notes".into()));
    assert_eq!(asked(&mut next, &mut bridge, "setOwnFrame false"), ["setOwnFrame false"]);
}

/// Steam's and Discord's windows: no frame asked for, and buttons of their
/// own at the other end from Saule's.
#[test]
fn an_app_that_asked_for_no_frame_is_left_as_it_drew_itself() {
    let Some(mut bridge) = start("frame-asked", "left") else {
        return;
    };
    let (app, id) = x11::App::open_as(&mut bridge, (600, 400), |x: &RustConnection, window| {
        let motif = x.intern_atom(false, b"_MOTIF_WM_HINTS").unwrap().reply().unwrap().atom;
        // Of its words only the frame's says something: none.
        x.change_property32(PropMode::REPLACE, window, motif, motif, &[2, 0, 0, 0, 0]).unwrap();
    });
    // Longer than an app is given to draw its bar.
    let opened = std::time::Instant::now();
    bridge.until("long enough", |_| (opened.elapsed() > Duration::from_millis(2200)).then_some(()));
    app.drain();
    let said: Vec<_> = bridge.desk.asked.iter().filter(|(i, a)| *i == id && a.starts_with("setOwnFrame")).collect();
    assert_eq!(said.iter().map(|(_, a)| a.as_str()).collect::<Vec<_>>(), ["setOwnFrame true"]);
}

#[test]
fn a_window_of_one_size_may_have_no_bar() {
    let Some(mut bridge) = start("frame-little", "left") else {
        return;
    };
    let mut app = App::open_as(&mut bridge, SIZE, WHITE, |window| {
        window.set_min_size(SIZE.0, SIZE.1);
        window.set_max_size(SIZE.0, SIZE.1);
    });
    std::thread::sleep(Duration::from_millis(1700));
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame true"), ["setOwnFrame true"]);
}

#[test]
fn an_app_that_says_it_is_not_maximised_is_not_zoomed() {
    let Some(mut bridge) = start("frame-zoom", "left") else {
        return;
    };
    // GTK 4 does, of every window it opens.
    let mut app = App::open_as(&mut bridge, SIZE, WHITE, |window| window.unset_maximized());
    app.toplevel.unset_maximized();
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame true"), ["setOwnFrame true"]);
    app.toplevel.set_maximized();
    app.toplevel.unset_maximized();
    app.toplevel.unset_maximized();
    let id = app.id;
    app.until(&mut bridge, "both zooms", |_, bridge| {
        (bridge.desk.asked.iter().filter(|(i, a)| *i == id && a == "zoom").count() == 2).then_some(())
    });
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.asked.iter().filter(|(_, a)| a == "zoom").count(), 2);
}

/// An app written the other way than Saule: its bar is mirrored, buttons and
/// all, and Saule's go where they are.
#[test]
fn an_app_written_the_other_way_has_them_at_its_end() {
    for (test, saule, mirrored, end) in [("frame-rtl", "left", true, " right"), ("frame-ltr", "right", false, " left")] {
        let Some(mut bridge) = start(test, saule) else {
            return;
        };
        let mut app = App::open(&mut bridge, SIZE, WHITE);
        draw_bar(&app, mirrored);
        let said = asked(&mut app, &mut bridge, "setTitleBar 44");
        assert!(said.iter().any(|a| a.starts_with("cover 1") && a.ends_with(end)), "{said:?}");
    }
}

#[test]
fn the_look_is_followed_while_an_app_runs() {
    let Some(mut bridge) = start("frame-look", "right") else {
        return;
    };
    // At the right, where the language is written from there.
    let mut app = App::open(&mut bridge, SIZE, WHITE);
    draw_bar(&app, true);
    let said = asked(&mut app, &mut bridge, "setTitleBar 44");
    assert!(said.iter().any(|a| a.starts_with("cover 1")), "{said:?}");
    // One of the themes with bars of their own: over the app's, which is
    // told to draw no buttons.
    look(&mut bridge, "mode dark\naccent 0.2 0.5 0.9\nbuttons none\n", "Saule-dark-");
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame false"), ["cover 0 left", "setTitleBar 0", "setOwnFrame false"]);
}

/// GTK 4 reads it nowhere else on X11: without, its own buttons stay at the
/// right, and a whole bar is put over its own.
#[test]
fn an_x11_app_is_told_where_its_buttons_go() {
    let Some(mut bridge) = start("frame-x11", "left") else {
        return;
    };
    let (app, _) = x11::App::open(&mut bridge, (480, 320));
    let atom = |name: &[u8]| app.x.intern_atom(false, name).unwrap().reply().unwrap().atom;
    let told = |bridge: &mut Bridge, what: &str| {
        bridge.until(what, |_| {
            let owner = app.x.get_selection_owner(atom(b"_XSETTINGS_S0")).unwrap().reply().unwrap().owner;
            let all = atom(b"_XSETTINGS_SETTINGS");
            let said = app.x.get_property(false, owner, all, AtomEnum::ANY, 0, 4000).unwrap().reply().ok()?.value;
            let said = String::from_utf8_lossy(&said).into_owned();
            let (_, after) = said.split_once("Gtk/DecorationLayout")?;
            (after.contains("close,minimize,maximize:") == (what == "the left")).then_some(())
        })
    };
    told(&mut bridge, "the left");
    look(&mut bridge, "mode dark\naccent 0.2 0.5 0.9\nbuttons none\n", "Saule-dark-");
    told(&mut bridge, "nowhere");
    // And of Reduce Motion, while the app is open.
    let moves = |bridge: &mut Bridge, wanted: u32| {
        bridge.until("motion", |_| {
            let owner = app.x.get_selection_owner(atom(b"_XSETTINGS_S0")).unwrap().reply().unwrap().owner;
            let all = atom(b"_XSETTINGS_SETTINGS");
            let said = app.x.get_property(false, owner, all, AtomEnum::ANY, 0, 4000).unwrap().reply().ok()?.value;
            let name = b"Gtk/EnableAnimations";
            // Behind the name when it changed last, then the number.
            let at = said.windows(name.len()).position(|part| part == name)? + name.len() + 4;
            (u32::from_le_bytes(said[at..at + 4].try_into().unwrap()) == wanted).then_some(())
        })
    };
    moves(&mut bridge, 1);
    look(&mut bridge, "mode dark\naccent 0.2 0.5 0.9\nbuttons left\nmotion reduced\n", "Saule-dark-");
    moves(&mut bridge, 0);
}

/// An app that says how small it may be shown is opened no smaller, and the
/// window manager is told, again where the app says another.
#[test]
fn an_app_is_shown_no_smaller_than_it_says() {
    let Some(mut bridge) = start("frame-least", "left") else {
        return;
    };
    let mut app = App::open_as(&mut bridge, (900, 620), WHITE, |window| window.set_min_size(340, 616));
    assert_eq!(bridge.desk.windows[&app.id].size, (800, 616));
    assert_eq!(asked(&mut app, &mut bridge, "setOwnFrame true"), ["least 340 616", "setOwnFrame true"]);
    app.toplevel.set_min_size(500, 4000);
    app.surface.damage_buffer(0, 0, 10, 10);
    app.surface.commit();
    assert_eq!(asked(&mut app, &mut bridge, "least 500 1080"), ["least 500 1080"]);

    // An app on X11, its least in pixels.
    let (_app, id) = x11::App::open_as(&mut bridge, (600, 400), |x: &RustConnection, window| {
        let hints = WmSizeHints { min_size: Some((320, 240)), ..Default::default() };
        hints.set_normal_hints(x, window).unwrap();
    });
    bridge.until("its least", |b| b.desk.asked.iter().any(|(i, a)| *i == id && a == "least 320 240").then_some(()));
}

/// The portal's file dialog for an app on X11, which cannot be named: a
/// dialog all the same, whose bar with no window buttons is all it has.
#[test]
fn a_portal_s_dialog_has_no_second_bar() {
    let Some(mut bridge) = start("frame-portal", "left") else {
        return;
    };
    bridge.desk.place = Some([300, 200, 0, 30, 1920, 1080]);
    let (_app, id) = x11::App::open(&mut bridge, (480, 300));
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    for _ in 0..40 {
        bridge.serve();
    }
    let mut portal = App::open_as(&mut bridge, SIZE, WHITE, |t| t.set_app_id("xdg-desktop-portal-gtk".into()));
    // Longer than an app is given to draw its bar.
    let opened = std::time::Instant::now();
    portal.until(&mut bridge, "long enough", |_, _| (opened.elapsed() > Duration::from_millis(2200)).then_some(()));
    assert_eq!(asked(&mut portal, &mut bridge, "setOwnFrame true"), ["setOwnFrame true"]);
}

#[test]
fn only_what_an_app_drew_anew_is_sent() {
    let Some(mut bridge) = start("frame-part", "left") else {
        return;
    };
    let mut app = App::open(&mut bridge, SIZE, WHITE);
    app.rest(&mut bridge);
    // One after another: what was drawn before is not counted again.
    for (x, y, w, h) in [(10, 200, 2, 20), (300, 250, 8, 4)] {
        let before = bridge.desk.windows[&app.id].frames;
        app.surface.attach(Some(&app.buffer(SIZE, WHITE)), 0, 0);
        app.surface.damage_buffer(x, y, w, h);
        app.surface.commit();
        app.until(&mut bridge, "the next frame", |app, bridge| (bridge.desk.windows[&app.id].frames > before).then_some(()));
        assert_eq!(bridge.desk.windows[&app.id].part, [x, y, w, h].map(i64::from));
    }
}

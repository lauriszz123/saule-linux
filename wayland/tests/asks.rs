//! What apps ask of the desktop beyond their windows: dialogs over their
//! windows, coming to the front, the screen kept on, text fields.

mod wl;
mod x11;

use std::time::{Duration, Instant};

use saule_ipc::Wire;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::dialog::v1::client::xdg_wm_dialog_v1::XdgWmDialogV1;
use wayland_protocols::xdg::foreign::zv1::client::{zxdg_exporter_v1::ZxdgExporterV1, zxdg_importer_v1::ZxdgImporterV1};
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exporter_v2::ZxdgExporterV2, zxdg_importer_v2::ZxdgImporterV2};
use wl::App;
use x11::Bridge;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, PropMode};
use x11rb::wrapper::ConnectionExt as _;

const WHITE: u32 = 0xFFFF_FFFF;
const PLACE: [i64; 6] = [300, 200, 0, 30, 1920, 1080];

#[test]
fn a_dialog_is_over_its_window_at_the_size_it_draws() {
    let Some(mut bridge) = Bridge::start("dialog", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (600, 400), WHITE);
    let handle = app.queue.handle();
    let surface = app.surface();
    let shell = app.client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
    let dialog = shell.get_toplevel(&handle, ());
    dialog.set_title("\tSave As".into());
    dialog.set_parent(Some(&app.toplevel));
    app.bind::<XdgWmDialogV1>(1).get_xdg_dialog(&dialog, &handle, ()).set_modal();
    let before = app.client.configured;
    surface.commit();
    app.until(&mut bridge, "leave to choose its size", |app, _| (app.client.configured > before).then_some(()));
    assert_eq!(app.client.told, (0, 0));
    app.draw(&surface, (320, 180), WHITE);
    let id = app.until(&mut bridge, "the dialog", |app, bridge| (bridge.desk.opened > app.id).then_some(bridge.desk.opened));
    let shown = &bridge.desk.windows[&id];
    // The app's own tab is not said: a title that has one is the bridge's.
    assert_eq!((shown.title.as_str(), shown.size), (format!("\tover\t{}\tmodal\tSave As", app.id).as_str(), (320, 180)));
    dialog.set_parent(None);
    app.until(&mut bridge, "a window of its own", |_, bridge| (bridge.desk.windows[&id].title == "Save As").then_some(()));
}

#[test]
fn an_x11_dialog_is_a_window_over_its_own() {
    let Some(mut bridge) = Bridge::start("dialog-x11", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let (app, id) = x11::App::open(&mut bridge, (600, 400));
    let owner = app.window;
    let (_, dialog) = x11::App::open_as(&mut bridge, (300, 200), |x, window| {
        let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
        x.change_property32(PropMode::REPLACE, window, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[owner]).unwrap();
        x.change_property32(PropMode::REPLACE, window, atom("_NET_WM_STATE"), AtomEnum::ATOM, &[atom("_NET_WM_STATE_MODAL")]).unwrap();
    });
    let title = bridge.desk.windows[&dialog].title.clone();
    assert!(title.starts_with(&format!("\tover\t{id}\tmodal\t")), "{title:?}");
}

/// VLC asks about privacy before its own window is shown, in a dialog that
/// says it is that one's.
#[test]
fn an_x11_dialog_before_its_window_keeps_its_size_and_is_over_it_once_it_comes() {
    let Some(mut bridge) = Bridge::start("dialog-first", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut own = 0;
    let (app, dialog) = x11::App::open_as(&mut bridge, (426, 373), |x, window| {
        own = x11rb::connection::Connection::generate_id(x).unwrap();
        let root = x11rb::connection::Connection::setup(x).roots[0].root;
        let plain = x11rb::protocol::xproto::CreateWindowAux::new();
        x.create_window(0, own, root, 0, 0, 600, 420, 0, x11rb::protocol::xproto::WindowClass::INPUT_OUTPUT, 0, &plain)
            .unwrap();
        x.change_property32(PropMode::REPLACE, window, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[own]).unwrap();
        let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
        let (kind, one) = (atom("_NET_WM_WINDOW_TYPE"), atom("_NET_WM_WINDOW_TYPE_DIALOG"));
        x.change_property32(PropMode::REPLACE, window, kind, AtomEnum::ATOM, &[one]).unwrap();
    });
    let shown = &bridge.desk.windows[&dialog];
    assert_eq!((shown.size, shown.resizable), ((426, 373), false));
    app.x.map_window(own).unwrap();
    x11rb::connection::Connection::flush(&app.x).unwrap();
    bridge.until("the dialog over its window", |bridge| {
        let window = bridge.desk.windows.iter().find(|(_, w)| w.size == (600, 420)).map(|(id, _)| *id)?;
        bridge.desk.windows[&dialog].title.starts_with(&format!("\tover\t{window}\t")).then_some(())
    });
}

#[test]
fn an_app_comes_to_the_front_with_leave_only() {
    let Some(mut bridge) = Bridge::start("activate", (1920, 1080)) else {
        return;
    };
    // Past the time an app just opened may come in.
    let mut first = App::open(&mut bridge, (600, 400), WHITE);
    let mut second = App::open(&mut bridge, (600, 400), WHITE);
    bridge.say(first.id, "focus", vec![Wire::Bool(false)]);
    std::thread::sleep(std::time::Duration::from_secs(16));
    let come = |app: &mut App, bridge: &mut Bridge| {
        let activation: XdgActivationV1 = app.bind(1);
        let asked = activation.get_activation_token(&app.queue.handle(), ());
        app.client.token = None;
        asked.set_serial(app.client.serial, app.client.seat.as_ref().unwrap());
        asked.set_surface(&app.surface);
        asked.commit();
        app.until(bridge, "a token", |app, _| app.client.token.clone())
    };
    // The one behind, by itself: it stays there.
    let own = come(&mut first, &mut bridge);
    first.bind::<XdgActivationV1>(1).activate(own, &first.surface);
    first.rest(&mut bridge);
    assert_eq!(bridge.desk.activated, []);
    // Given leave by the one in front, as a link clicked opens a browser.
    let given = come(&mut second, &mut bridge);
    first.bind::<XdgActivationV1>(1).activate(given, &first.surface);
    first.until(&mut bridge, "the window asked for", |first, bridge| (bridge.desk.activated == [first.id]).then_some(()));
}

#[test]
fn an_x11_app_just_opened_comes_to_the_front() {
    let Some(mut bridge) = Bridge::start("activate-x11", (1920, 1080)) else {
        return;
    };
    let (app, id) = x11::App::open(&mut bridge, (600, 400));
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    for _ in 0..20 {
        bridge.serve();
    }
    let active = app.x.intern_atom(false, b"_NET_ACTIVE_WINDOW").unwrap().reply().unwrap().atom;
    let ask = ClientMessageEvent::new(32, app.window, active, [1, 0, 0, 0, 0]);
    let to = EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT;
    app.x.send_event(false, app.root, to, ask).unwrap();
    x11rb::connection::Connection::flush(&app.x).unwrap();
    bridge.until("the window asked for", |bridge| (bridge.desk.activated == [id]).then_some(()));
}

#[test]
fn a_film_keeps_the_screen_on() {
    let Some(mut bridge) = Bridge::start("awake", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (600, 400), WHITE);
    assert_eq!(bridge.desk.awake, None);
    let handle = app.queue.handle();
    let kept = app.bind::<ZwpIdleInhibitManagerV1>(1).create_inhibitor(&app.surface, &handle, ());
    app.until(&mut bridge, "the screen kept on", |_, bridge| bridge.desk.awake.take());
    kept.destroy();
    app.until(&mut bridge, "it let go", |_, bridge| (bridge.desk.awake == Some(0)).then_some(()));
    bridge.desk.awake = None;
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.awake, None);

    // A window manager that is told who, and what.
    bridge.desk.keeps = true;
    let kept = app.bind::<ZwpIdleInhibitManagerV1>(1).create_inhibitor(&app.surface, &handle, ());
    app.until(&mut bridge, "the screen kept on", |_, bridge| {
        let (_, what, seconds) = bridge.desk.kept.last()?;
        (what == "display" && *seconds > 0).then_some(())
    });
    kept.destroy();
    app.until(&mut bridge, "it let go", |_, bridge| (bridge.desk.kept.last()?.2 == 0).then_some(()));
    assert_eq!(bridge.desk.awake, None);
}

#[test]
fn nothing_wakes_the_bridge_while_nothing_happens() {
    let Some(mut bridge) = Bridge::start("rest", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (600, 400), WHITE);
    app.rest(&mut bridge);
    // Until Xwayland, which the tests start, has gone again.
    let until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < until {
        bridge.serve();
        app.turn();
    }
    let woken = || {
        let status = std::fs::read_to_string(format!("/proc/{}/status", bridge.child.id())).unwrap();
        let line = status.lines().find_map(|line| line.strip_prefix("voluntary_ctxt_switches:")).unwrap();
        line.trim().parse::<u32>().unwrap()
    };
    let before = woken();
    std::thread::sleep(Duration::from_secs(5));
    let times = woken() - before;
    assert!(times <= 1, "woken {times} times in five seconds");
}

#[test]
fn a_text_field_brings_the_keyboard_and_takes_what_no_key_has() {
    let Some(mut bridge) = Bridge::start("typing", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (600, 400), WHITE);
    let handle = app.queue.handle();
    let field = app.bind::<ZwpTextInputManagerV3>(1).get_text_input(app.client.seat.as_ref().unwrap(), &handle, ());
    app.until(&mut bridge, "the keyboard in it", |app, _| app.client.field.then_some(()));
    assert!(!bridge.desk.windows[&app.id].typing);
    field.enable();
    field.commit();
    app.until(&mut bridge, "the keyboard asked for", |app, bridge| bridge.desk.windows[&app.id].typing.then_some(()));
    // GTK says it as its window opens, and again with every tap in the field.
    field.enable();
    field.commit();
    app.until(&mut bridge, "it asked for again", |app, bridge| (bridge.desk.windows[&app.id].typed == 2).then_some(()));
    // What is said of the field with each letter is no tap.
    field.commit();
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.windows[&app.id].typed, 2);
    bridge.say(app.id, "text", vec![Wire::Str("🙂".into())]);
    app.until(&mut bridge, "the text", |app, _| (app.client.put == ["🙂"]).then_some(()));
    bridge.say(app.id, "focus", vec![Wire::Bool(false)]);
    app.until(&mut bridge, "the keyboard gone", |app, bridge| (!bridge.desk.windows[&app.id].typing).then_some(()));
}

#[test]
fn an_x11_window_opened_full_screen_is() {
    let Some(mut bridge) = Bridge::start("first-state", (1920, 1080)) else {
        return;
    };
    let (_app, id) = x11::App::open_as(&mut bridge, (300, 200), |x, window| {
        let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
        let full = [atom("_NET_WM_STATE_FULLSCREEN")];
        x.change_property32(PropMode::REPLACE, window, atom("_NET_WM_STATE"), AtomEnum::ATOM, &full).unwrap();
    });
    bridge.until("the whole screen asked for", |bridge| bridge.desk.windows[&id].fullscreen.then_some(()));
}

#[test]
fn a_window_is_full_screen_by_the_window_managers_doing_too() {
    let Some(mut bridge) = Bridge::start("full-told", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (600, 400), WHITE);
    for on in [true, false, true] {
        bridge.tell("fullScreen", vec![Wire::Int(app.id), Wire::Bool(on)]);
        app.until(&mut bridge, "the app told", |app, _| (app.client.full == on).then_some(()));
    }
}

#[test]
fn an_x11_picture_with_no_window_under_it_is_shown() {
    let Some(mut bridge) = Bridge::start("splash", (1920, 1080)) else {
        return;
    };
    let (app, _) = x11::App::open_as(&mut bridge, (400, 250), |x, window| {
        let alone = x11rb::protocol::xproto::ChangeWindowAttributesAux::new().override_redirect(1);
        x.change_window_attributes(window, &alone).unwrap();
    });
    assert_eq!(app.size(), (400, 250));
}

#[test]
fn a_dialog_is_of_its_windows_app() {
    let Some(mut bridge) = Bridge::start("dialog-app", (1920, 1080)) else {
        return;
    };
    let mut app = App::open_as(&mut bridge, (600, 400), WHITE, |toplevel| toplevel.set_app_id("nothing".into()));
    app.until(&mut bridge, "its app", |app, bridge| (bridge.desk.windows[&app.id].app == "nothing\tNothing").then_some(()));
    let handle = app.queue.handle();
    let surface = app.surface();
    let shell = app.client.shell.as_ref().unwrap().get_xdg_surface(&surface, &handle, ());
    let dialog = shell.get_toplevel(&handle, ());
    dialog.set_app_id("soffice".into());
    dialog.set_parent(Some(&app.toplevel));
    dialog.set_min_size(300, 200);
    dialog.set_max_size(300, 200);
    surface.commit();
    app.until(&mut bridge, "the dialog's app", |app, bridge| {
        let id = bridge.desk.opened;
        (id > app.id && bridge.desk.windows[&id].app == "nothing\tNothing").then_some(())
    });
}

/// The portal's file chooser for an app on X11, which has no window to name
/// to a Wayland program.
#[test]
fn a_portal_s_dialog_for_an_x11_app_is_over_the_window_in_use() {
    let Some(mut bridge) = Bridge::start("dialog-nameless", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let (_app, id) = x11::App::open(&mut bridge, (600, 400));
    let over = format!("\tover\t{id}\t");
    let other = App::open_as(&mut bridge, (300, 200), WHITE, |toplevel| toplevel.set_app_id("nothing".into()));
    assert!(!bridge.desk.windows[&other.id].title.starts_with(&over));
    bridge.say(other.id, "focus", vec![Wire::Bool(false)]);
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    for _ in 0..40 {
        bridge.serve();
    }
    let portal = App::open_as(&mut bridge, (300, 200), WHITE, |t| t.set_app_id("xdg-desktop-portal-gtk".into()));
    let title = &bridge.desk.windows[&portal.id].title;
    assert!(title.starts_with(&over), "{title:?}");
}

/// The portal's file chooser, over the browser's window: each version of
/// `xdg_foreign` on either side.
#[test]
fn another_programs_dialog_is_over_the_window_it_was_named() {
    let Some(mut bridge) = Bridge::start("dialog-foreign", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open_as(&mut bridge, (600, 400), WHITE, |toplevel| toplevel.set_app_id("nothing".into()));
    let handle = app.queue.handle();
    app.bind::<ZxdgExporterV1>(1).export(&app.surface, &handle, ());
    app.until(&mut bridge, "the first name", |app, _| (app.client.names.len() == 1).then_some(()));
    let second = app.bind::<ZxdgExporterV2>(1).export_toplevel(&app.surface, &handle, ());
    app.until(&mut bridge, "the second", |app, _| (app.client.names.len() == 2).then_some(()));
    let names = app.client.names.clone();

    let mut portal = App::open(&mut bridge, (300, 200), WHITE);
    let handle = portal.queue.handle();
    let over = format!("\tover\t{}\t", app.id);
    let is_over = |bridge: &Bridge, portal: &App| bridge.desk.windows[&portal.id].title.starts_with(&over);
    for (which, name) in names.iter().enumerate() {
        let old = portal.bind::<ZxdgImporterV1>(1).import(name.clone(), &handle, ());
        old.set_parent_of(&portal.surface);
        portal.until(&mut bridge, "the first version's", |portal, bridge| is_over(bridge, portal).then_some(()));
        old.destroy();
        portal.until(&mut bridge, "let go of", |portal, bridge| (!is_over(bridge, portal)).then_some(()));
        let new = portal.bind::<ZxdgImporterV2>(1).import_toplevel(name.clone(), &handle, ());
        new.set_parent_of(&portal.surface);
        portal.until(&mut bridge, "the second version's", |portal, bridge| is_over(bridge, portal).then_some(()));
        if which == 0 {
            new.destroy();
        }
    }
    portal.until(&mut bridge, "the window's app", |portal, bridge| {
        (bridge.desk.windows[&portal.id].app == "nothing\tNothing").then_some(())
    });
    // The window is named no more, and a name nobody gave is nothing.
    second.destroy();
    app.connection.flush().unwrap();
    portal.until(&mut bridge, "a window of its own", |portal, bridge| (!is_over(bridge, portal)).then_some(()));
    portal.bind::<ZxdgImporterV1>(1).import("made up".into(), &handle, ()).set_parent_of(&portal.surface);
    portal.until(&mut bridge, "no such window", |portal, _| portal.client.unnamed.then_some(()));
}

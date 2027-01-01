//! Menus, lists and tooltips: each in a window of its own over the one it
//! belongs to, whole wherever that is, and on the screen.

mod wl;
mod x11;

use saule_ipc::Wire;
use wayland_client::protocol::{wl_subcompositor, wl_surface};
use wayland_client::Proxy;
use wayland_protocols::xdg::shell::client::xdg_positioner::ConstraintAdjustment as Adjust;
use wl::{App, Menu, Told};
use x11::Bridge;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt, CreateWindowAux, EventMask, WindowClass};
use x11rb::protocol::Event;

const WHITE: u32 = 0xFFFF_FFFF;
const RED: u32 = 0xFFFF_0000;

/// The window at (300, 200) of a screen of 1920×1080 with a bar 30 high.
const PLACE: [i64; 6] = [300, 200, 0, 30, 1920, 1080];

fn number(surface: &wl_surface::WlSurface) -> u32 {
    surface.id().protocol_id()
}

/// The menu shown: the window it has, by number.
fn shown(app: &mut App, bridge: &mut Bridge, menu: &Menu, size: (i32, i32)) -> i64 {
    let before = bridge.desk.opened;
    app.draw(&menu.surface, size, RED);
    app.until(bridge, "the menu's window", |_, bridge| {
        let id = bridge.desk.opened;
        (id > before && bridge.desk.windows[&id].frame().is_some()).then_some(id)
    })
}

#[test]
fn a_menu_past_its_windows_edge_is_seen_whole() {
    let Some(mut bridge) = Bridge::start("popup-over", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let menu = app.menu(&mut bridge, (150, 80), (300, 400), Adjust::all());
    assert_eq!(app.client.menu, Some((150, 80, 300, 400)));
    let id = shown(&mut app, &mut bridge, &menu, (300, 400));
    let window = &bridge.desk.windows[&id];
    assert_eq!(window.title, format!("\tpopup\t{}\t150\t80", app.id));
    assert_eq!((window.frame(), window.pixel(299, 399)), (Some((300, 400)), RED));
    assert!(window.glass && !window.resizable);
    // The window under it is as it was.
    assert_eq!(bridge.desk.windows[&app.id].pixel(199, 99), WHITE);

    // A press in it is the menu's, and one said of the window under it,
    // the pointer having been brought here with the button down, too.
    app.heard();
    bridge.pointer(id, 20, 390);
    let told = app.until(&mut bridge, "the pointer", |app, _| app.client.events.pop());
    assert_eq!(told, Told::Enter(number(&menu.surface), 20.0, 390.0));
    // Said late of the window it came from.
    bridge.say(app.id, "leave", Vec::new());
    bridge.pointer(app.id, 151, 81);
    app.rest(&mut bridge);
    assert_eq!(app.heard(), vec![Told::Motion(1.0, 1.0)]);

    menu.popup.destroy();
    menu.shell.destroy();
    menu.surface.destroy();
    app.until(&mut bridge, "the menu gone", |_, bridge| (!bridge.desk.windows.contains_key(&id)).then_some(()));
}

#[test]
fn a_menu_near_the_screens_edge_is_put_where_it_fits() {
    let Some(mut bridge) = Bridge::start("popup-edge", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some([1700, 800, 0, 30, 1920, 1080]);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    // Slid along to the edge.
    let menu = app.menu(&mut bridge, (150, 80), (300, 400), Adjust::SlideX | Adjust::SlideY);
    assert_eq!(app.client.menu, Some((-80, -120, 300, 400)));
    menu.popup.destroy();
    // On the other side of what it is for.
    app.menu(&mut bridge, (150, 80), (300, 400), Adjust::FlipX | Adjust::FlipY);
    assert_eq!(app.client.menu, Some((-149, -319, 300, 400)));
}

#[test]
fn a_menu_is_kept_in_its_window_where_it_can_only_be_drawn_there() {
    let Some(mut bridge) = Bridge::start("popup-within", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let menu = app.menu(&mut bridge, (150, 80), (100, 60), Adjust::all());
    let (x, y, ..) = app.client.menu.unwrap();
    assert!(x + 100 <= 200 && y + 60 <= 100, "at {x}, {y}");
    app.draw(&menu.surface, (100, 60), RED);
    app.until(&mut bridge, "the menu", |app, bridge| {
        (bridge.desk.windows[&app.id].pixel(i64::from(x) + 99, i64::from(y) + 59) == RED).then_some(())
    });
    assert_eq!(bridge.desk.opened, 1);
}

#[test]
fn a_press_elsewhere_closes_a_menu() {
    let Some(mut bridge) = Bridge::start("popup-close", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let menu = app.menu(&mut bridge, (10, 10), (50, 50), Adjust::all());
    let id = shown(&mut app, &mut bridge, &menu, (50, 50));
    bridge.say(id, "close", Vec::new());
    app.until(&mut bridge, "the menu closed", |app, bridge| {
        (app.client.menu_done && !bridge.desk.windows.contains_key(&id)).then_some(())
    });
}

/// The app's menu has the keyboard while it is open: closed by a press
/// elsewhere, its window has it again, to be typed in and, on a tablet, for
/// the field in it to ask for the keyboard on the screen.
#[test]
fn the_keyboard_is_back_in_the_window_once_its_menu_is_closed() {
    let Some(mut bridge) = Bridge::start("popup-keys", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let (one, on) = (app.id, number(&app.surface));
    app.until(&mut bridge, "the keyboard", |app, _| app.client.events.contains(&Told::Typing(on)).then_some(()));
    for outside in [false, true] {
        let menu = app.menu(&mut bridge, (10, 10), (50, 50), Adjust::all());
        menu.popup.grab(app.client.seat.as_ref().unwrap(), app.client.serial);
        let id = shown(&mut app, &mut bridge, &menu, (50, 50));
        let in_menu = Told::Typing(number(&menu.surface));
        app.until(&mut bridge, "the keyboard in the menu", |app, _| app.client.events.contains(&in_menu).then_some(()));
        app.heard();
        if outside {
            bridge.say(id, "close", Vec::new());
        } else {
            bridge.pointer(one, 150, 90);
            bridge.say(one, "button", vec![Wire::Int(1), Wire::Bool(true)]);
            bridge.say(one, "button", vec![Wire::Int(1), Wire::Bool(false)]);
        }
        app.until(&mut bridge, "the menu closed", |app, _| app.client.menu_done.then_some(()));
        app.until(&mut bridge, "the keyboard back", |app, _| app.client.events.contains(&Told::Typing(on)).then_some(()));
        menu.popup.destroy();
        menu.shell.destroy();
        menu.surface.destroy();
        app.rest(&mut bridge);
    }
}

#[test]
fn a_menu_goes_with_its_window() {
    let Some(mut bridge) = Bridge::start("popup-gone", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let menu = app.menu(&mut bridge, (10, 10), (50, 50), Adjust::all());
    shown(&mut app, &mut bridge, &menu, (50, 50));
    // The app ends as it is.
    drop(app);
    bridge.until("nothing left", |bridge| bridge.desk.windows.is_empty().then_some(()));
}

#[test]
fn a_surface_that_takes_no_input_lets_it_through() {
    let Some(mut bridge) = Bridge::start("popup-input", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    // A video laid over the page, as browsers do.
    let video = app.surface();
    let sub: wl_subcompositor::WlSubcompositor = app.bind(1);
    let handle = app.queue.handle();
    sub.get_subsurface(&video, &app.surface, &handle, ()).set_position(50, 20);
    let none = app.client.compositor.as_ref().unwrap().create_region(&handle, ());
    video.set_input_region(Some(&none));
    app.draw(&video, (100, 60), RED);
    app.surface.commit();
    app.until(&mut bridge, "the video", |app, bridge| (bridge.desk.windows[&app.id].pixel(60, 30) == RED).then_some(()));
    app.heard();
    bridge.pointer(app.id, 60, 30);
    let told = app.until(&mut bridge, "the pointer", |app, _| app.client.events.pop());
    assert_eq!(told, Told::Enter(number(&app.surface), 60.0, 30.0));
}

#[test]
fn an_x11_menu_is_seen_whole_and_on_the_screen() {
    let Some(mut bridge) = Bridge::start("popup-x11", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some([1700, 800, 0, 30, 1920, 1080]);
    let (app, window) = x11::App::open(&mut bridge, (200, 100));
    let menu = app.x.generate_id().unwrap();
    let look = CreateWindowAux::new()
        .override_redirect(1)
        .background_pixel(0xFF_0000)
        .event_mask(EventMask::BUTTON_PRESS | EventMask::POINTER_MOTION);
    app.x.create_window(0, menu, app.root, 150, 80, 300, 400, 0, WindowClass::INPUT_OUTPUT, 0, &look).unwrap();
    app.x.map_window(menu).unwrap();
    app.x.flush().unwrap();
    let id = bridge.until("the menu's window", |bridge| {
        let id = bridge.desk.opened;
        (id > window && bridge.desk.windows[&id].frame().is_some()).then_some(id)
    });
    // 80 to the left of its window and 120 above, where the screen ends.
    assert_eq!(bridge.desk.windows[&id].title, format!("\tpopup\t{window}\t-80\t-120"));
    assert_eq!(bridge.desk.windows[&id].frame(), Some((300, 400)));
    app.drain();
    bridge.pointer(id, 290, 395);
    bridge.click(id);
    let at = bridge.until("the click", |_| match app.x.poll_for_event() {
        Ok(Some(Event::ButtonPress(e))) => Some((e.event, e.event_x, e.event_y)),
        _ => None,
    });
    assert_eq!(at, (menu, 290, 395));
    // Moved by its app, as a tooltip follows the pointer.
    app.x.configure_window(menu, &ConfigureWindowAux::new().x(300).y(-200)).unwrap();
    app.x.flush().unwrap();
    let moved = format!("\tpopup\t{window}\t-80\t-200");
    bridge.until("the menu moved", |bridge| (bridge.desk.windows[&id].title == moved).then_some(()));
    app.x.unmap_window(menu).unwrap();
    app.x.flush().unwrap();
    bridge.until("the menu gone", |bridge| (!bridge.desk.windows.contains_key(&id)).then_some(()));
}

#[test]
fn a_menu_over_a_window_of_another_scale_is_where_it_belongs() {
    let Some(mut bridge) = Bridge::start("popup-scale", (1920, 1080)) else {
        return;
    };
    bridge.desk.scale = 1.5;
    bridge.desk.place = Some(PLACE);
    let mut app = App::open(&mut bridge, (200, 100), WHITE);
    let menu = app.menu(&mut bridge, (100, 50), (60, 40), Adjust::all());
    // An app that draws a pixel a point: as large as the rest all the same.
    let id = shown(&mut app, &mut bridge, &menu, (60, 40));
    let window = &bridge.desk.windows[&id];
    assert_eq!(window.title, format!("\tpopup\t{}\t150\t75", app.id));
    assert_eq!((window.frame(), window.pixel(89, 59)), (Some((90, 60)), RED));
    app.heard();
    bridge.say(id, "pointer", vec![Wire::Float(30.0), Wire::Float(15.0)]);
    let told = app.until(&mut bridge, "the pointer", |app, _| app.client.events.pop());
    assert_eq!(told, Told::Enter(number(&menu.surface), 20.0, 10.0));
}

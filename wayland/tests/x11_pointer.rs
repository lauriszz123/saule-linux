//! Where an X11 app is told the pointer is, from end to end: the bridge
//! itself and a real Xwayland, between a stand-in for the window manager
//! (its display service and `saule.wm`) and an X11 window opened here.
//!
//! X keeps the pointer within its screen, so an X screen smaller than a
//! window moves every click past its edge back to it (TLauncher, #161).

mod x11;

use saule_ipc::Wire;
use x11::{App, Bridge};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt;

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

/// A game as X11 games turn their view with the mouse (GLFW, SDL): the
/// pointer hidden and taken, put back in the middle after each movement.
#[test]
fn a_game_that_takes_the_pointer_hears_the_mouse_past_the_window_s_edge() {
    use x11rb::protocol::xfixes::ConnectionExt as _;
    use x11rb::protocol::xproto::{EventMask, GrabMode};

    let Some(mut bridge) = Bridge::start("turning", (1920, 1080)) else {
        return;
    };
    let (app, id) = App::open(&mut bridge, (640, 400));
    app.clicked(&mut bridge, id, 320, 200);
    assert_eq!(bridge.desk.holding, None, "nothing asked for it yet");

    let middle = |app: &App| {
        app.x.warp_pointer(x11rb::NONE, app.window, 0, 0, 0, 0, 320, 200).unwrap();
        app.x.flush().unwrap();
    };
    app.x.xfixes_query_version(5, 0).unwrap().reply().unwrap();
    app.x.xfixes_hide_cursor(app.window).unwrap();
    let events = EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS;
    app.x
        .grab_pointer(true, app.window, events, GrabMode::ASYNC, GrabMode::ASYNC, app.window, x11rb::NONE, x11rb::CURRENT_TIME)
        .unwrap()
        .reply()
        .unwrap();
    middle(&app);
    bridge.until("the pointer held", |bridge| (bridge.desk.holding == Some(id)).then_some(()));

    // Much further than the window is wide.
    let mut turned = 0;
    for _ in 0..30 {
        app.drain();
        bridge.say(id, "moved", Vec::from([50.0, 0.0, 50.0, 0.0].map(Wire::Float)));
        turned += bridge.until("the mouse moving", |_| match app.x.poll_for_event() {
            Ok(Some(x11rb::protocol::Event::MotionNotify(e))) if e.event_x != 320 => Some(e.event_x - 320),
            _ => None,
        });
        middle(&app);
        for _ in 0..3 {
            bridge.serve();
        }
    }
    assert_eq!(turned, 30 * 50);

    // Another window, or a search, has the keyboard: the pointer is free,
    // and held again when the game is back.
    bridge.say(id, "focus", vec![Wire::Bool(false)]);
    bridge.until("the pointer free", |bridge| bridge.desk.holding.is_none().then_some(()));
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    bridge.until("the pointer held again", |bridge| (bridge.desk.holding == Some(id)).then_some(()));

    app.x.ungrab_pointer(x11rb::CURRENT_TIME).unwrap();
    app.x.xfixes_show_cursor(app.window).unwrap();
    app.x.flush().unwrap();
    bridge.until("the pointer let go", |bridge| bridge.desk.holding.is_none().then_some(()));
    // And the window manager is told each time, which keeps what hides at the
    // screen's edges away meanwhile.
    bridge.until("the last of it said", |bridge| {
        let said: Vec<&str> =
            bridge.desk.asked.iter().filter(|(of, text)| *of == id && text.starts_with("hold")).map(|(_, text)| &**text).collect();
        (said == ["hold on", "hold off", "hold on", "hold off"]).then_some(())
    });
}

/// Two fingers on a touchpad scroll in parts of a notch, and an X11 app
/// (Steam) counts whole ones.
#[test]
fn a_touchpad_s_small_scrolls_come_to_an_x11_app_as_notches() {
    let Some(mut bridge) = Bridge::start("scroll", (1920, 1080)) else {
        return;
    };
    let (app, id) = App::open(&mut bridge, (640, 400));
    app.clicked(&mut bridge, id, 320, 200);
    for _ in 0..20 {
        bridge.serve();
    }
    app.drain();
    let mut moved = 0;
    let mut scrolled = |bridge: &mut Bridge, by: f64, times: usize| -> Vec<u8> {
        for _ in 0..times {
            // The window manager says where it is before each.
            bridge.pointer(id, 320, 200);
            bridge.say(id, "wheel", vec![Wire::Float(0.0), Wire::Float(by)]);
        }
        let mut pressed = Vec::new();
        for _ in 0..40 {
            bridge.serve();
            while let Ok(Some(event)) = app.x.poll_for_event() {
                match event {
                    x11rb::protocol::Event::ButtonPress(e) => pressed.push(e.detail),
                    x11rb::protocol::Event::MotionNotify(_) => moved += 1,
                    _ => {}
                }
            }
        }
        pressed
    };
    assert_eq!(scrolled(&mut bridge, -1.0, 2), [5, 5], "a mouse's wheel, down");
    // A hair past whole ones: the server adds them up in binary.
    assert_eq!(scrolled(&mut bridge, -0.1, 31), [5, 5, 5], "fingers, down");
    assert_eq!(scrolled(&mut bridge, -0.004, 500), [5, 5], "fingers, slowly down");
    // Steam starts its count again at a move between two steps.
    assert_eq!(moved, 0, "the pointer stood still");
}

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

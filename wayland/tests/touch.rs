//! A finger on an app's window is a finger to it, where it asked for them.

mod wl;
mod x11;

use saule_ipc::Wire;
use wayland_client::Proxy;
use wl::{App, Told};
use x11::Bridge;

fn press(bridge: &mut Bridge, id: i64, down: bool) {
    bridge.say(id, "button", vec![Wire::Int(1), Wire::Bool(down)]);
}

#[test]
fn a_finger_is_told_as_one_to_an_app_that_asked() {
    let Some(mut bridge) = Bridge::start("touch", (1920, 1080)) else {
        return;
    };
    let mut app = App::open(&mut bridge, (600, 400), 0xFFFF_FFFF);
    bridge.say(app.id, "touch", vec![Wire::Bool(true)]);
    app.rest(&mut bridge);
    // One that has not asked has the pointer.
    bridge.pointer(app.id, 50, 60);
    press(&mut bridge, app.id, true);
    press(&mut bridge, app.id, false);
    app.until(&mut bridge, "the click", |app, _| app.client.events.contains(&Told::Button(0x110, false)).then_some(()));

    app.client.seat.as_ref().unwrap().get_touch(&app.queue.handle(), ());
    app.rest(&mut bridge);
    app.heard();
    bridge.pointer(app.id, 100, 120);
    press(&mut bridge, app.id, true);
    bridge.pointer(app.id, 100, 80);
    press(&mut bridge, app.id, false);
    app.until(&mut bridge, "the finger lifted", |app, _| app.client.events.contains(&Told::Lifted).then_some(()));
    let told: Vec<Told> = app.heard().into_iter().filter(|e| !matches!(e, Told::Motion(..))).collect();
    let on = app.surface.id().protocol_id();
    assert_eq!(told, [Told::Touched(on, 100.0, 120.0), Told::Drawn(100.0, 80.0), Told::Lifted]);

    // A window dragged by its app's own bar: the finger is not its any more.
    press(&mut bridge, app.id, true);
    app.until(&mut bridge, "the finger", |app, _| app.client.events.iter().any(|e| matches!(e, Told::Touched(..))).then_some(()));
    app.toplevel._move(app.client.seat.as_ref().unwrap(), app.client.serial);
    app.until(&mut bridge, "the finger taken", |app, _| app.client.events.contains(&Told::TouchGone).then_some(()));
}

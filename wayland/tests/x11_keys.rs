//! A Mac's Command shortcuts, as a Linux app is told of them.

mod x11;

use saule_ipc::Wire;
use x11::{App, Bridge};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt, EventMask, KeyButMask};
use x11rb::protocol::Event;

const CTRL: u16 = 4;
const SHIFT: u16 = 1;

fn app(bridge: &mut Bridge) -> (App, i64) {
    let (app, id) = App::open(bridge, (400, 300));
    let look = ChangeWindowAttributesAux::new().event_mask(EventMask::KEY_PRESS);
    app.x.change_window_attributes(app.window, &look).unwrap();
    app.x.flush().unwrap();
    bridge.until("the keyboard", |_| (app.x.get_input_focus().unwrap().reply().unwrap().focus == app.window).then_some(()));
    assert_eq!(e_heard(bridge, &app, id), (18, 0));
    for _ in 0..10 {
        bridge.serve();
    }
    app.drain();
    (app, id)
}

fn key(bridge: &mut Bridge, id: i64, name: &str, down: bool) {
    let mut said = vec![Wire::Str(name.into()), Wire::Bool(down)];
    said.extend([false; 3].map(Wire::Bool));
    bridge.say(id, "key", said);
}

/// The next `count` keys pressed that are not modifiers: which (Linux's
/// number) and with what held.
fn pressed(bridge: &mut Bridge, app: &App, count: usize) -> Vec<(u8, u16)> {
    let mut keys = Vec::new();
    bridge.until("the keys", |_| {
        while let Ok(Some(event)) = app.x.poll_for_event() {
            if let Event::KeyPress(e) = event {
                if ![29, 42].contains(&(e.detail - 8)) {
                    keys.push((e.detail - 8, u16::from(e.state) & u16::from(KeyButMask::CONTROL | KeyButMask::SHIFT)));
                }
            }
        }
        (keys.len() >= count).then_some(())
    });
    keys
}

/// E typed in the window until its app hears one, as it is told of it: a
/// window's surface is there a moment after it is shown, and what is typed
/// before that is typed nowhere.
fn e_heard(bridge: &mut Bridge, app: &App, id: i64) -> (u8, u16) {
    bridge.until("an E", |bridge| {
        key(bridge, id, "e", true);
        key(bridge, id, "e", false);
        for _ in 0..5 {
            bridge.serve();
            while let Ok(Some(event)) = app.x.poll_for_event() {
                if let Event::KeyPress(e) = event {
                    return Some((e.detail - 8, u16::from(e.state) & u16::from(KeyButMask::CONTROL | KeyButMask::SHIFT)));
                }
            }
        }
        None
    })
}

#[test]
fn command_is_ctrl_and_the_ends_of_the_line() {
    let Some(mut bridge) = Bridge::start("command", (1920, 1080)) else {
        return;
    };
    let (app, id) = app(&mut bridge);
    for (name, told) in [
        ("w", vec![(17, CTRL)]),
        ("left", vec![(102, 0)]),
        ("backspace", vec![(102, SHIFT), (14, 0)]),
    ] {
        key(&mut bridge, id, "lgui", true);
        key(&mut bridge, id, name, true);
        key(&mut bridge, id, name, false);
        key(&mut bridge, id, "lgui", false);
        assert_eq!(pressed(&mut bridge, &app, told.len()), told, "{name}");
    }
    // Command let go of, a letter is a letter.
    key(&mut bridge, id, "w", true);
    key(&mut bridge, id, "w", false);
    assert_eq!(pressed(&mut bridge, &app, 1), [(17, 0)]);
}

/// Option and an arrow, as the window manager says it where windows float:
/// by a word, with Ctrl and without Alt, over and over while Option is held;
/// and Alt with the next key that is something else, and with an arrow
/// where they are tiled.
#[test]
fn option_and_an_arrow_is_a_word_and_alt_is_alt_after() {
    let Some(mut bridge) = Bridge::start("option", (1920, 1080)) else {
        return;
    };
    let (app, id) = app(&mut bridge);
    let heard = |bridge: &mut Bridge, count: usize| {
        let mut keys = Vec::new();
        bridge.until("the keys", |_| {
            while let Ok(Some(event)) = app.x.poll_for_event() {
                if let Event::KeyPress(e) = event {
                    if ![29, 42, 56].contains(&(e.detail - 8)) {
                        let held = KeyButMask::CONTROL | KeyButMask::SHIFT | KeyButMask::MOD1;
                        keys.push((e.detail - 8, u16::from(e.state) & u16::from(held)));
                    }
                }
            }
            (keys.len() >= count).then_some(())
        });
        keys
    };
    const ALT: u16 = 8;
    key(&mut bridge, id, "lalt", true);
    for name in ["left", "left", "backspace"] {
        key(&mut bridge, id, "lgui", true);
        key(&mut bridge, id, name, true);
        key(&mut bridge, id, "lgui", false);
        key(&mut bridge, id, name, false);
    }
    assert_eq!(heard(&mut bridge, 3), [(105, CTRL), (105, CTRL), (14, CTRL)]);
    key(&mut bridge, id, "f", true);
    key(&mut bridge, id, "f", false);
    assert_eq!(heard(&mut bridge, 1), [(33, ALT)]);
    key(&mut bridge, id, "lalt", false);
    key(&mut bridge, id, "f", true);
    key(&mut bridge, id, "f", false);
    assert_eq!(heard(&mut bridge, 1), [(33, 0)]);
    key(&mut bridge, id, "lalt", true);
    key(&mut bridge, id, "left", true);
    key(&mut bridge, id, "left", false);
    key(&mut bridge, id, "lalt", false);
    assert_eq!(heard(&mut bridge, 1), [(105, ALT)]);
}

/// Command and N, which opens a window: the keyboard goes to that one
/// before the keys are let go of.
#[test]
fn nothing_stays_down_as_the_keyboard_goes_to_another_window() {
    let Some(mut bridge) = Bridge::start("another", (1920, 1080)) else {
        return;
    };
    let (first, one) = app(&mut bridge);
    key(&mut bridge, one, "lgui", true);
    key(&mut bridge, one, "n", true);
    assert_eq!(pressed(&mut bridge, &first, 1), [(49, CTRL)]);
    bridge.say(one, "focus", vec![Wire::Bool(false)]);

    let (second, two) = app(&mut bridge);
    key(&mut bridge, two, "n", false);
    key(&mut bridge, two, "lgui", false);
    assert_eq!(e_heard(&mut bridge, &second, two), (18, 0));

    // Nor is the first still told that Command is down.
    bridge.say(two, "focus", vec![Wire::Bool(false)]);
    bridge.say(one, "focus", vec![Wire::Bool(true)]);
    bridge.until("the keyboard", |_| (first.x.get_input_focus().unwrap().reply().unwrap().focus == first.window).then_some(()));
    assert_eq!(e_heard(&mut bridge, &first, one), (18, 0));
}

/// Command and W or Q: the window is gone before the keys are let go of,
/// which nobody is told of then.
#[test]
fn nothing_stays_down_as_a_window_closes() {
    let Some(mut bridge) = Bridge::start("closing", (1920, 1080)) else {
        return;
    };
    let (first, one) = app(&mut bridge);
    bridge.pointer(one, 20, 20);
    bridge.say(one, "button", vec![Wire::Int(1), Wire::Bool(true)]);
    key(&mut bridge, one, "lgui", true);
    key(&mut bridge, one, "w", true);
    assert_eq!(pressed(&mut bridge, &first, 1), [(17, CTRL)]);
    drop(first);
    bridge.until("the window closed", |bridge| (!bridge.desk.windows.contains_key(&one)).then_some(()));

    // `app` types an E, and has it as one.
    let (second, two) = app(&mut bridge);
    let look = ChangeWindowAttributesAux::new().event_mask(EventMask::POINTER_MOTION);
    second.x.change_window_attributes(second.window, &look).unwrap();
    second.x.flush().unwrap();
    let held = bridge.until("the pointer", |bridge| {
        bridge.pointer(two, 30, 30);
        bridge.pointer(two, 40, 40);
        match second.x.poll_for_event() {
            Ok(Some(Event::MotionNotify(e))) => Some(u16::from(e.state) & u16::from(KeyButMask::BUTTON1)),
            _ => None,
        }
    });
    assert_eq!(held, 0);
}

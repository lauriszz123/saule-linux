//! Drag and drop: among Linux apps, and files between them and the rest.

mod wl;
mod x11;

use saule_ipc::Wire;
use wl::drag::whole;
use x11::{App as X11App, Bridge};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, PropMode, WindowClass};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

const PLACE: [i64; 6] = [100, 100, 0, 30, 1920, 1080];
const LIST: &str = "text/uri-list";

fn text(text: &str) -> Wire {
    Wire::Str(text.into())
}

fn at(x: f64, y: f64) -> [Wire; 2] {
    [Wire::Float(x), Wire::Float(y)]
}

fn entered(id: i64, path: &str, (x, y): (f64, f64), wish: &str) -> Vec<Wire> {
    let [x, y] = at(x, y);
    vec![Wire::Int(id), Wire::List(vec![text(path)]), x, y, text(wish)]
}

fn dropped(path: &str, (x, y): (f64, f64)) -> Vec<Wire> {
    let [x, y] = at(x, y);
    vec![Wire::List(vec![text(path)]), x, y]
}

fn button(bridge: &mut Bridge, id: i64, down: bool) {
    bridge.say(id, "button", vec![Wire::Int(1), Wire::Bool(down)]);
}

/// What the window manager was last told of a drag.
fn said(bridge: &Bridge, what: &str) -> Option<()> {
    (bridge.desk.drags.last()? == what).then_some(())
}

fn desk(name: &str, scale: f64) -> Option<Bridge> {
    let mut bridge = Bridge::start(name, (1920, 1080))?;
    bridge.desk.place = Some(PLACE);
    bridge.desk.scale = scale;
    Some(bridge)
}

#[test]
fn files_from_the_system_are_let_go_on_an_app() {
    let Some(mut bridge) = desk("dropped", 2.0) else {
        return;
    };
    let mut app = wl::App::open(&mut bridge, (300, 200), 0xff20_4060);
    app.device();
    app.rest(&mut bridge);
    let id = app.id;
    assert_eq!(bridge.desk.drags, ["followDrags"]);

    bridge.tell("dragEntered", entered(id, "/home/ada/A b.txt", (40.0, 50.0), ""));
    app.until(&mut bridge, "the files", |app, _| (app.client.drag.at == Some((40.0, 50.0))).then_some(()));
    assert!(app.client.drag.types.iter().any(|kind| kind == LIST));
    app.takes(LIST);
    app.until(&mut bridge, "what it says", |_, bridge| said(bridge, "dragSays move true"));
    // Not here.
    app.refuses();
    app.until(&mut bridge, "what it says", |_, bridge| said(bridge, "dragSays  true"));
    app.takes(LIST);
    let [x, y] = at(60.0, 70.0);
    bridge.tell("dragMoved", vec![x, y, text("copy")]);
    app.until(&mut bridge, "the files moved", |app, _| (app.client.drag.at == Some((60.0, 70.0))).then_some(()));
    // Option is held.
    app.takes(LIST);
    app.until(&mut bridge, "what it says", |_, bridge| said(bridge, "dragSays copy true"));

    bridge.tell("dropped", dropped("/home/ada/A b.txt", (60.0, 70.0)));
    app.until(&mut bridge, "the drop", |app, _| app.client.drag.dropped.then_some(()));
    let (mut list, mut came) = (app.receives(LIST), Vec::new());
    let list = app.until(&mut bridge, "the list", |_, _| whole(&mut list, &mut came));
    assert_eq!(list, "file:///home/ada/A%20b.txt\r\n");
    app.client.drag.offer.take().unwrap().finish();
    app.until(&mut bridge, "what became of it", |_, bridge| said(bridge, "dragDone copy"));

    // The pointer is the app's again.
    app.heard();
    bridge.pointer(id, 20, 20);
    button(&mut bridge, id, true);
    app.until(&mut bridge, "a press", |app, _| {
        app.client.events.iter().any(|e| matches!(e, wl::Told::Button(0x110, true))).then_some(())
    });
}

#[test]
fn files_let_go_where_none_are_taken_are_given_back() {
    let Some(mut bridge) = desk("refused", 1.0) else {
        return;
    };
    let mut app = wl::App::open(&mut bridge, (300, 200), 0xff20_4060);
    app.device();
    app.rest(&mut bridge);
    let id = app.id;
    bridge.tell("dragEntered", entered(id, "/tmp/a", (40.0, 50.0), ""));
    app.until(&mut bridge, "the files", |app, _| app.client.drag.at);
    app.refuses();
    app.rest(&mut bridge);
    bridge.tell("dropped", dropped("/tmp/a", (40.0, 50.0)));
    app.until(&mut bridge, "what became of it", |_, bridge| said(bridge, "dragDone "));
    assert!(!app.client.drag.dropped);

    // Carried on, and out of it again.
    bridge.tell("dragEntered", entered(id, "/tmp/a", (40.0, 50.0), ""));
    app.until(&mut bridge, "the files", |app, _| app.client.drag.at);
    bridge.tell("dragLeft", vec![]);
    app.until(&mut bridge, "them gone", |app, _| app.client.drag.at.is_none().then_some(()));
}

#[test]
fn what_is_dragged_goes_from_one_app_to_another() {
    let Some(mut bridge) = desk("between", 1.0) else {
        return;
    };
    let mut to = wl::App::open(&mut bridge, (300, 200), 0xff20_4060);
    to.device();
    to.rest(&mut bridge);
    let mut from = wl::App::open(&mut bridge, (300, 200), 0xff60_4020);
    let (one, two) = (from.id, to.id);
    bridge.pointer(one, 10, 10);
    button(&mut bridge, one, true);
    from.until(&mut bridge, "the press", |app, _| {
        app.client.events.iter().any(|e| matches!(e, wl::Told::Button(_, true))).then_some(())
    });
    let icon = from.surface();
    let source = from.drags("text/plain", "words", Some(&icon));
    icon.attach(Some(&from.buffer((20, 10), 0xffc0_0000)), 0, 0);
    icon.offset(4, 6);
    icon.damage_buffer(0, 0, 20, 10);
    icon.commit();
    from.rest(&mut bridge);

    // Each window is told of the pointer: the one it was pressed in too,
    // which is not under it.
    for x in [30, 40] {
        bridge.pointer(one, x + 500, 40);
        bridge.pointer(two, x, 40);
        to.until(&mut bridge, "it over the other", |app, _| (app.client.drag.at == Some((f64::from(x), 40.0))).then_some(()));
    }
    bridge.pointer(one, 45, 45);
    from.rest(&mut bridge);
    to.rest(&mut bridge);
    assert_eq!(to.client.drag.at, Some((40.0, 40.0)));
    // Its picture is by the pointer.
    let cursor = to.until(&mut bridge, "the picture", |_, bridge| {
        let cursor = bridge.desk.windows[&two].cursor.clone();
        cursor.starts_with("picture:").then_some(cursor)
    });
    let parts: Vec<i64> = cursor.split(':').skip(1).map(|n| n.parse().unwrap()).collect();
    assert_eq!(parts[1..], [0, 0]);
    assert_eq!(bridge.desk.windows[&parts[0]].pixel(22, 14), 0xffc0_0000);

    to.takes("text/plain");
    to.rest(&mut bridge);
    button(&mut bridge, one, false);
    to.until(&mut bridge, "the drop", |app, _| app.client.drag.dropped.then_some(()));
    let (mut words, mut came) = (to.receives("text/plain"), Vec::new());
    let words = to.until(&mut bridge, "the words", |_, _| {
        from.turn();
        whole(&mut words, &mut came)
    });
    assert_eq!(words, "words");
    to.client.drag.offer.take().unwrap().finish();
    from.until(&mut bridge, "the end", |app, _| {
        to.turn();
        (app.client.drag.ended == Some("finished")).then_some(())
    });
    // Of no files the window manager hears nothing.
    assert_eq!(bridge.desk.drags, ["followDrags"]);
    drop(source);
}

#[test]
fn an_app_s_files_are_carried_by_the_window_manager() {
    let Some(mut bridge) = desk("carried", 1.0) else {
        return;
    };
    let mut app = wl::App::open(&mut bridge, (300, 200), 0xff20_4060);
    let id = app.id;
    bridge.pointer(id, 10, 10);
    button(&mut bridge, id, true);
    app.until(&mut bridge, "the press", |app, _| {
        app.client.events.iter().any(|e| matches!(e, wl::Told::Button(_, true))).then_some(())
    });
    let _source = app.drags(LIST, "file:///usr\r\nfile:///nowhere/a%20b\r\n", None);
    app.until(&mut bridge, "them carried", |_, bridge| said(bridge, "startDrag /usr/ /nowhere/a b 2 items"));
    // Over its own window, which takes none.
    bridge.tell("dragEntered", entered(id, "/usr", (20.0, 20.0), ""));
    app.until(&mut bridge, "what it says", |_, bridge| said(bridge, "dragSays  true"));
    bridge.tell("dropped", dropped("/usr", (20.0, 20.0)));
    button(&mut bridge, id, false);
    app.until(&mut bridge, "what became of it", |_, bridge| said(bridge, "dragDone "));
    app.until(&mut bridge, "the end", |app, _| (app.client.drag.ended == Some("cancelled")).then_some(()));
}

#[test]
fn files_from_the_system_are_let_go_on_an_x11_app() {
    let Some(mut bridge) = desk("x11", 1.0) else {
        return;
    };
    let (app, id) = X11App::open(&mut bridge, (400, 300));
    let x = &app.x;
    let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    x.change_property32(PropMode::REPLACE, app.window, atom("XdndAware"), AtomEnum::ATOM, &[5]).unwrap();
    x.flush().unwrap();
    bridge.tell("dragEntered", entered(id, "/tmp/a b", (40.0, 50.0), ""));
    let message = |bridge: &mut Bridge, name: &str| {
        let wanted = atom(name);
        bridge.until(name, |_| {
            while let Some(event) = x.poll_for_event().unwrap() {
                match event {
                    Event::ClientMessage(e) if e.type_ == wanted => return Some(e.data.as_data32()),
                    _ => {}
                }
            }
            None
        })
    };
    let enter = message(&mut bridge, "XdndEnter");
    assert_eq!((enter[1] >> 24, enter[2]), (5, atom(LIST)));
    let from = enter[0];
    let place = message(&mut bridge, "XdndPosition");
    assert_eq!(place[2], 40 << 16 | 50);
    let say = |name: &str, data: [u32; 5]| {
        x.send_event(false, from, EventMask::NO_EVENT, ClientMessageEvent::new(32, from, atom(name), data)).unwrap();
        x.flush().unwrap();
    };
    say("XdndStatus", [app.window, 1, 0, 0, atom("XdndActionCopy")]);
    bridge.until("what it says", |bridge| said(bridge, "dragSays copy true"));

    bridge.tell("dropped", dropped("/tmp/a b", (40.0, 50.0)));
    // A last place with it, answered as the first.
    message(&mut bridge, "XdndPosition");
    say("XdndStatus", [app.window, 1, 0, 0, atom("XdndActionCopy")]);
    message(&mut bridge, "XdndDrop");
    let taker = x.generate_id().unwrap();
    let root = x.setup().roots[0].root;
    x.create_window(0, taker, root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new()).unwrap();
    x.convert_selection(taker, atom("XdndSelection"), atom(LIST), atom("TAKEN"), x11rb::CURRENT_TIME).unwrap();
    x.flush().unwrap();
    bridge.until("the list", |_| {
        matches!(x.poll_for_event().unwrap(), Some(Event::SelectionNotify(e)) if e.property != x11rb::NONE).then_some(())
    });
    let list = x.get_property(false, taker, atom("TAKEN"), AtomEnum::ANY, 0, 1000).unwrap().reply().unwrap();
    assert_eq!(String::from_utf8(list.value).unwrap(), "file:///tmp/a%20b\r\n");
    say("XdndFinished", [app.window, 1, atom("XdndActionCopy"), 0, 0]);
    bridge.until("what became of it", |bridge| said(bridge, "dragDone copy"));
}

/// An app that drags a file, which the window manager carries: it has the
/// pointer from then on, and says itself which window the file is over.
fn carried(bridge: &mut Bridge) -> (wl::App, impl Sized) {
    let mut from = wl::App::open(bridge, (300, 200), 0xff60_4020);
    let id = from.id;
    bridge.pointer(id, 10, 10);
    button(bridge, id, true);
    from.until(bridge, "the press", |app, _| {
        app.client.events.iter().any(|e| matches!(e, wl::Told::Button(_, true))).then_some(())
    });
    let source = from.drags(LIST, "file:///tmp/a%20b\r\n", None);
    from.until(bridge, "it carried", |_, bridge| said(bridge, "startDrag /tmp/a b a b"));
    bridge.tell("dragEntered", entered(id, "/tmp/a b", (20.0, 20.0), ""));
    from.rest(bridge);
    bridge.tell("dragLeft", vec![]);
    (from, source)
}

#[test]
fn an_app_s_files_are_let_go_on_another() {
    let Some(mut bridge) = desk("carried-on", 1.0) else {
        return;
    };
    let mut to = wl::App::open(&mut bridge, (300, 200), 0xff20_4060);
    to.device();
    to.rest(&mut bridge);
    let (mut from, _source) = carried(&mut bridge);
    bridge.tell("dragEntered", entered(to.id, "/tmp/a b", (40.0, 50.0), ""));
    to.until(&mut bridge, "it over the other", |app, _| (app.client.drag.at == Some((40.0, 50.0))).then_some(()));
    to.takes(LIST);
    to.until(&mut bridge, "what it says", |_, bridge| (bridge.desk.drags.last()?.ends_with(" true") && !bridge.desk.drags.last()?.contains("  ")).then_some(()));
    let [x, y] = at(60.0, 70.0);
    bridge.tell("dragMoved", vec![x, y, text("")]);
    to.until(&mut bridge, "it moved", |app, _| (app.client.drag.at == Some((60.0, 70.0))).then_some(()));
    // The button first, as the app it is from has the pointer.
    let id = from.id;
    button(&mut bridge, id, false);
    from.rest(&mut bridge);
    assert!(from.client.drag.ended.is_none());
    bridge.tell("dropped", dropped("/tmp/a b", (60.0, 70.0)));
    to.until(&mut bridge, "the drop", |app, _| app.client.drag.dropped.then_some(()));
    let (mut list, mut came) = (to.receives(LIST), Vec::new());
    let list = to.until(&mut bridge, "the list", |_, _| {
        from.turn();
        whole(&mut list, &mut came)
    });
    assert_eq!(list, "file:///tmp/a%20b\r\n");
    to.client.drag.offer.take().unwrap().finish();
    from.until(&mut bridge, "the end", |app, _| {
        to.turn();
        (app.client.drag.ended == Some("finished")).then_some(())
    });
    assert!(bridge.desk.drags.last().unwrap().starts_with("dragDone ") && bridge.desk.drags.last().unwrap().len() > 9);
}

#[test]
fn an_app_s_files_are_let_go_on_an_x11_app() {
    let Some(mut bridge) = desk("carried-x11", 1.0) else {
        return;
    };
    let (app, to) = X11App::open(&mut bridge, (400, 300));
    let x = &app.x;
    let atom = |name: &str| x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    x.change_property32(PropMode::REPLACE, app.window, atom("XdndAware"), AtomEnum::ATOM, &[5]).unwrap();
    x.flush().unwrap();
    let (mut from, _source) = carried(&mut bridge);
    bridge.tell("dragEntered", entered(to, "/tmp/a b", (40.0, 50.0), ""));
    let mut message = |bridge: &mut Bridge, name: &str| {
        let wanted = atom(name);
        from.until(bridge, name, |_, _| {
            while let Some(event) = x.poll_for_event().unwrap() {
                match event {
                    Event::ClientMessage(e) if e.type_ == wanted => return Some(e.data.as_data32()),
                    _ => {}
                }
            }
            None
        })
    };
    let own = message(&mut bridge, "XdndEnter")[0];
    message(&mut bridge, "XdndPosition");
    let status = ClientMessageEvent::new(32, own, atom("XdndStatus"), [app.window, 1, 0, 0, atom("XdndActionCopy")]);
    x.send_event(false, own, EventMask::NO_EVENT, status).unwrap();
    x.flush().unwrap();
    bridge.until("what it says", |bridge| said(bridge, "dragSays copy true"));
    let id = bridge.desk.opened;
    button(&mut bridge, id, false);
    bridge.tell("dropped", dropped("/tmp/a b", (40.0, 50.0)));
    message(&mut bridge, "XdndDrop");
    let done = ClientMessageEvent::new(32, own, atom("XdndFinished"), [app.window, 1, atom("XdndActionCopy"), 0, 0]);
    x.send_event(false, own, EventMask::NO_EVENT, done).unwrap();
    x.flush().unwrap();
    bridge.until("what became of it", |bridge| said(bridge, "dragDone copy"));
}

#[test]
fn an_app_s_files_let_go_elsewhere_end_its_drag() {
    let Some(mut bridge) = desk("carried-off", 1.0) else {
        return;
    };
    let (mut from, _source) = carried(&mut bridge);
    let id = from.id;
    button(&mut bridge, id, false);
    bridge.tell("dragEnded", vec![text("move")]);
    let told = std::time::Instant::now();
    from.until(&mut bridge, "the end", |app, _| (app.client.drag.ended == Some("cancelled")).then_some(()));
    assert!(told.elapsed() < std::time::Duration::from_secs(1));
}

/// An X11 app drags what it has as `kinds`, and has gone out of its window
/// with it: the window X has under the pointer there. That of its own is
/// the one X's window manager has put round it.
fn pulled(bridge: &mut Bridge, app: &X11App, id: i64, kinds: &[&str]) -> (u32, u32) {
    let atom = |name: &str| app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let under = |_: &mut Bridge| {
        app.x.flush().unwrap();
        Some(app.x.query_pointer(app.root).unwrap().reply().unwrap().child)
    };
    // Its surface is there a moment after it is shown.
    let mut brought = 0;
    bridge.until("the pointer over the window", |bridge| {
        brought += 1;
        bridge.pointer(id, 40 + brought % 2, 50);
        matches!(app.x.poll_for_event().unwrap(), Some(Event::MotionNotify(_))).then_some(())
    });
    button(bridge, id, true);
    hears(bridge, app, "the press", |e| matches!(e, Event::ButtonPress(_)).then_some(()));
    app.x.set_selection_owner(app.window, atom("XdndSelection"), x11rb::CURRENT_TIME).unwrap();
    app.x.flush().unwrap();
    (0..20).for_each(|_| bridge.serve());
    bridge.pointer(id, 60, 50);
    (0..20).for_each(|_| bridge.serve());
    let inside = under(bridge).unwrap();
    bridge.pointer(id, -30, 50);
    let over = bridge.until("the window out there", |bridge| under(bridge).filter(|child| *child != inside));
    let aware = app.x.get_property(false, over, atom("XdndAware"), AtomEnum::ANY, 0, 1).unwrap().reply().unwrap();
    assert!(!aware.value.is_empty(), "nothing out there takes a drag");
    let kinds: Vec<u32> = kinds.iter().map(|kind| atom(kind)).collect();
    let kind = |i: usize| kinds.get(i).copied().unwrap_or(0);
    tell(app, over, "XdndEnter", [app.window, 5 << 24, kind(0), kind(1), kind(2)]);
    tell(app, over, "XdndPosition", [app.window, 0, 0, 0, atom("XdndActionCopy")]);
    (over, inside)
}

fn tell(app: &X11App, over: u32, name: &str, data: [u32; 5]) {
    let what = app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    app.x.send_event(false, over, EventMask::NO_EVENT, ClientMessageEvent::new(32, over, what, data)).unwrap();
    app.x.flush().unwrap();
}

/// What the app hears next that `wanted` takes; asked for its files, it
/// gives them.
fn hears<T>(bridge: &mut Bridge, app: &X11App, name: &str, mut wanted: impl FnMut(&Event) -> Option<T>) -> T {
    bridge.until(name, |_| {
        while let Some(event) = app.x.poll_for_event().unwrap() {
            if let Event::SelectionRequest(e) = &event {
                app.x.change_property8(PropMode::REPLACE, e.requestor, e.property, e.target, b"file:///usr\r\nfile:///nowhere/a%20b\r\n").unwrap();
                let answer = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: e.time,
                    requestor: e.requestor,
                    selection: e.selection,
                    target: e.target,
                    property: e.property,
                };
                app.x.send_event(false, e.requestor, EventMask::NO_EVENT, answer).unwrap();
                app.x.flush().unwrap();
            }
            if let Some(found) = wanted(&event) {
                return Some(found);
            }
        }
        None
    })
}

#[test]
fn files_dragged_out_of_an_x11_app_are_carried_by_the_window_manager() {
    let Some(mut bridge) = desk("out", 1.0) else {
        return;
    };
    let (app, id) = X11App::open_as(&mut bridge, (400, 300), |x, window| {
        let events = EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION;
        x.change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(events)).unwrap();
    });
    bridge.say(id, "focus", vec![Wire::Bool(true)]);
    let atom = |name: &str| app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let (over, _) = pulled(&mut bridge, &app, id, &[LIST]);
    let status = atom("XdndStatus");
    let taken = hears(&mut bridge, &app, "whether they are taken", |e| match e {
        Event::ClientMessage(e) if e.type_ == status => Some(e.data.as_data32()),
        _ => None,
    });
    assert_eq!((taken[0], taken[1] & 1, taken[4]), (over, 1, atom("XdndActionCopy")));
    // Let go of, for the app, which is done with them.
    hears(&mut bridge, &app, "the button", |e| matches!(e, Event::ButtonRelease(_)).then_some(()));
    bridge.until("them carried", |bridge| said(bridge, "startDrag /usr/ /nowhere/a b 2 items"));
    tell(&app, over, "XdndDrop", [app.window, 0, 0, 0, 0]);
    let finished = atom("XdndFinished");
    let done = hears(&mut bridge, &app, "that they have arrived", |e| match e {
        Event::ClientMessage(e) if e.type_ == finished => Some(e.data.as_data32()),
        _ => None,
    });
    assert_eq!((done[0], done[1]), (over, 1));
    // And not a second time, as the button goes up.
    bridge.pointer(id, 40, 60);
    button(&mut bridge, id, false);
    button(&mut bridge, id, true);
    let mut ups = 0;
    hears(&mut bridge, &app, "the next press", |e| {
        ups += usize::from(matches!(e, Event::ButtonRelease(_)));
        matches!(e, Event::ButtonPress(_)).then_some(())
    });
    assert_eq!(ups, 0);
}

#[test]
fn words_dragged_out_of_an_x11_app_come_back_to_it() {
    let Some(mut bridge) = desk("words", 1.0) else {
        return;
    };
    let (app, id) = X11App::open(&mut bridge, (400, 300));
    let atom = |name: &str| app.x.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let (over, inside) = pulled(&mut bridge, &app, id, &["UTF8_STRING"]);
    let status = atom("XdndStatus");
    let taken = hears(&mut bridge, &app, "whether they are taken", |e| match e {
        Event::ClientMessage(e) if e.type_ == status => Some(e.data.as_data32()),
        _ => None,
    });
    assert_eq!((taken[0], taken[1] & 1), (over, 0));
    bridge.pointer(id, 70, 50);
    bridge.until("its own window", |_| {
        (app.x.query_pointer(app.root).unwrap().reply().unwrap().child == inside).then_some(())
    });
    assert!(!bridge.desk.drags.iter().any(|said| said.starts_with("startDrag")));
}

//! An app's item in the bar, from its session bus to the window manager.

mod x11;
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

use std::sync::mpsc::channel;

use item::chat;
use media::Value;
use saule_ipc::Wire;
use x11::Bridge;

#[test]
fn an_app_s_item_is_in_the_bar_with_its_menu() {
    let Some(mut bridge) = Bridge::start("status", (1920, 1080)) else {
        return;
    };
    bridge.desk.place = Some([0, 0, 0, 0, 1920, 1080]);
    let (send, heard) = channel();
    let (change, changed) = channel();
    let address = format!("unix:path={}/bus", bridge.folder.display());
    std::thread::spawn(move || chat(&address, send, changed));

    let item = |bridge: &Bridge| bridge.desk.windows.iter().find(|(_, shown)| shown.title.starts_with("\tstatus\t")).map(|(id, _)| *id);
    let id = bridge.until("the item", |bridge| item(bridge).filter(|id| bridge.desk.windows[id].frames > 0));
    assert!(bridge.desk.windows[&id].title.ends_with(" chat\tChat"), "{:?}", bridge.desk.windows[&id].title);
    assert_eq!(bridge.desk.windows[&id].frame(), Some((18, 18)));
    assert_eq!(bridge.desk.windows[&id].pixel(9, 9), 0xffc8_0000);
    assert!(bridge.desk.windows[&id].glass);

    bridge.click(id);
    let (under, lines) = bridge.until("its menu", |bridge| bridge.desk.menu.take());
    assert_eq!(under, id);
    let line = |id: &str, title: &str| (id.to_string(), title.to_string());
    assert_eq!(lines, [line("7", "Open Chat"), line("8", "Quit")]);

    change.send("named").unwrap();
    bridge.say(id, "text", vec![Wire::Str("menu 7".into())]);
    bridge.until("the choice", |_| {
        heard.try_iter().find(|(member, body)| member == "Event" && body[..2] == [Value::Int(7), Value::Str("clicked".into())])
    });
    bridge.until("its new name", |bridge| bridge.desk.windows[&id].title.ends_with("\tTwo messages").then_some(()));
    change.send("passive").unwrap();
    bridge.say(id, "wheel", vec![Wire::Float(0.0), Wire::Float(1.0)]);
    bridge.until("the item put away", |bridge| item(bridge).is_none().then_some(()));
}

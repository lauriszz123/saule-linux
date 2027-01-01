//! An app's item in the bar, as the app has it on its session bus.

use std::sync::mpsc::{Receiver, Sender};

use crate::body::{self, array, number, variant, Body};
use crate::media::{pad, put_str, Bus, Message, Value};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";

/// A chat, on the bus of the bridge, answering what it is asked: each call
/// but those for what it is comes by `heard`.
pub fn chat(address: &str, heard: Sender<(String, Vec<Value>)>, changed: Receiver<&'static str>) {
    // SAFETY: the only one that reads it is started after.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address) };
    let mut bus = Bus::soon().unwrap();
    // It comes a moment after the bus does.
    let there = |bus: &mut Bus| {
        let has = bus.call("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner", &[WATCHER]);
        has.unwrap() == [Value::Bool(true)]
    };
    while !there(&mut bus) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    bus.call(WATCHER, "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem", &["/chat"]).unwrap();
    let mut name = "Chat";
    let mut status = "Active";
    while let Ok(message) = bus.read() {
        if message.kind == 1 {
            let body = answer(&message, name, status);
            bus.reply(&message, &body.signature, &body.bytes).unwrap();
            if message.member != "GetAll" {
                let _ = heard.send((message.member.clone(), message.body));
            }
        }
        // Told in the test's time: with the next thing it is asked.
        match changed.try_recv() {
            Ok("named") => {
                name = "Two messages";
                bus.signal(None, "/chat", "org.kde.StatusNotifierItem", "NewToolTip", &Body::default()).unwrap();
            }
            Ok("passive") => {
                status = "Passive";
                bus.signal(None, "/chat", "org.kde.StatusNotifierItem", "NewStatus", &Body::default().string(status)).unwrap();
            }
            _ => {}
        }
    }
}

fn answer(message: &Message, name: &str, status: &str) -> Body {
    let entry = |out: &mut Vec<u8>, name: &str, kind: &str, write: &dyn Fn(&mut Vec<u8>)| {
        pad(out, 8);
        put_str(out, name);
        variant(out, kind, write);
    };
    let text = |out: &mut Vec<u8>, name: &str, value: &str| entry(out, name, "s", &|out| put_str(out, value));
    match message.member.as_str() {
        "GetAll" => Body::default().with("a{sv}", |out| {
            array(out, 8, |out| {
                text(out, "Id", "chat");
                text(out, "Title", name);
                text(out, "Status", status);
                entry(out, "Menu", "o", &|out| put_str(out, "/chat/Menu"));
                // A red square, 2 by 2.
                entry(out, "IconPixmap", "a(iiay)", &|out| {
                    array(out, 8, |out| {
                        number(out, 2);
                        number(out, 2);
                        body::bytes(out, &[255, 200, 0, 0].repeat(4));
                    });
                });
            });
        }),
        "GetLayout" => {
            let line = |out: &mut Vec<u8>, id: u32, label: &str| {
                variant(out, "(ia{sv}av)", |out| {
                    pad(out, 8);
                    number(out, id);
                    array(out, 8, |out| text(out, "label", label));
                    array(out, 1, |_| {});
                });
            };
            Body::default().number(1).with("(ia{sv}av)", |out| {
                pad(out, 8);
                number(out, 0);
                array(out, 8, |_| {});
                array(out, 1, |out| {
                    line(out, 7, "_Open Chat");
                    line(out, 8, "Quit");
                });
            })
        }
        "AboutToShow" => Body::default().with("b", |out| number(out, 0)),
        _ => Body::default(),
    }
}

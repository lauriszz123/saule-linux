//! What apps find on their session bus, asked by the real bus's own tools:
//! somewhere to keep passwords (`secrets.rs`), and notifications
//! (`notices.rs`). Skipped, saying so, where those tools are not installed.

mod x11;

use std::process::{Child, Command, Stdio};

use x11::{lines_of, App, Bridge};
use x11rb::protocol::xproto::{AtomEnum, PropMode};
use x11rb::wrapper::ConnectionExt as _;

/// `busctl` or another tool, on the bridge's bus.
fn on_the_bus(bridge: &Bridge, program: &str, args: &[&str]) -> Option<Child> {
    let bus = format!("unix:path={}", bridge.folder.join("bus").display());
    let mut command = Command::new(program);
    command.args(args).env("DBUS_SESSION_BUS_ADDRESS", bus).stdin(Stdio::null()).stdout(Stdio::piped());
    match command.spawn() {
        Ok(child) => Some(child),
        Err(_) => {
            eprintln!("skipped: {program} is not installed");
            None
        }
    }
}

/// What it says until it ends, the bridge served meanwhile.
fn said(bridge: &mut Bridge, mut child: Child) -> String {
    let lines = lines_of(child.stdout.take().unwrap());
    bridge.until("the bus's tool", |_| child.try_wait().unwrap());
    lines.iter().collect::<Vec<_>>().join("\n")
}

#[test]
fn a_secret_is_kept_and_given_back() {
    let Some(mut bridge) = Bridge::start("secrets", (1920, 1080)) else {
        return;
    };
    let ask = |bridge: &mut Bridge, path: &str, iface: &str, rest: &[&str]| {
        let iface = format!("org.freedesktop.Secret.{iface}");
        let args = [&["--user", "call", "org.freedesktop.secrets", path, &iface], rest].concat();
        let child = on_the_bus(bridge, "busctl", &args)?;
        Some(said(bridge, child))
    };
    let service = "/org/freedesktop/secrets";
    // The bus and the service on it are a moment behind the bridge.
    let Some(mut opened) = ask(&mut bridge, service, "Service", &["OpenSession", "sv", "plain", "s", ""]) else {
        return;
    };
    for _ in 0..20 {
        if !opened.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        opened = ask(&mut bridge, service, "Service", &["OpenSession", "sv", "plain", "s", ""]).unwrap();
    }
    let session = "/org/freedesktop/secrets/session/plain";
    assert_eq!(opened, format!("vo s \"\" \"{session}\""));
    let default = "/org/freedesktop/secrets/aliases/default";
    let secret = ["2", "104", "105"];
    let item = [
        &["CreateItem", "a{sv}(oayays)b", "2", "org.freedesktop.Secret.Item.Label", "s", "A key"][..],
        &["org.freedesktop.Secret.Item.Attributes", "a{ss}", "1", "app", "one", session, "0"],
        &secret,
        &["text/plain", "true"],
    ]
    .concat();
    let kept = "/org/freedesktop/secrets/collection/login/1";
    assert_eq!(ask(&mut bridge, default, "Collection", &item).unwrap(), format!("oo \"{kept}\" \"/\""));
    let found = ask(&mut bridge, service, "Service", &["SearchItems", "a{ss}", "1", "app", "one"]).unwrap();
    assert_eq!(found, format!("aoao 1 \"{kept}\" 0"));
    let given = ask(&mut bridge, kept, "Item", &["GetSecret", "o", session]).unwrap();
    assert_eq!(given, format!("(oayays) \"{session}\" 0 2 104 105 \"text/plain\""));
}

#[test]
fn a_notification_is_shown_and_its_answer_told() {
    let Some(mut bridge) = Bridge::start("notices", (1920, 1080)) else {
        return;
    };
    let args = ["-h", "string:desktop-entry:nothing", "-A", "reply=Reply", "Ada", "Hello <b>there</b>"];
    let mut asked = None;
    // As above: tried until the service is there.
    for _ in 0..20 {
        let Some(mut child) = on_the_bus(&bridge, "notify-send", &args) else {
            return;
        };
        let lines = lines_of(child.stdout.take().unwrap());
        let since = std::time::Instant::now();
        while bridge.desk.notices.is_empty() && child.try_wait().unwrap().is_none() && since.elapsed().as_secs() < 5 {
            bridge.serve();
        }
        if !bridge.desk.notices.is_empty() {
            asked = Some((child, lines));
            break;
        }
        let _ = child.kill();
        let _ = child.wait();
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let (mut child, lines) = asked.expect("the notification");
    let shown = ("nothing\tNothing".to_string(), "Ada".to_string(), "Hello there".to_string(), vec!["Reply".to_string()]);
    assert_eq!(bridge.desk.notices, [shown]);
    // It waits for its answer.
    for _ in 0..20 {
        bridge.serve();
    }
    assert!(child.try_wait().unwrap().is_none());
    bridge.answer_notice(1, "Reply");
    bridge.until("notify-send's end", |_| child.try_wait().unwrap());
    assert_eq!(lines.iter().collect::<Vec<_>>(), ["reply"]);
}

/// Electron's apps, started a second time, tell the first and end.
#[test]
fn a_running_app_opened_again_comes_forward() {
    let Some(mut bridge) = Bridge::start("again-open", (1920, 1080)) else {
        return;
    };
    let class = b"nothing\0Nothing\0";
    let (_app, id) = App::open_as(&mut bridge, (300, 200), |x, window| {
        x.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, class).unwrap();
    });
    assert!(bridge.desk.activated.is_empty());
    bridge.open("nothing");
    bridge.until("its window in front", |bridge| (bridge.desk.activated == [id]).then_some(()));
}

/// GTK 4 asks the portal for its look and nobody else, and the portal is
/// not there until Flatpak brings it.
#[test]
fn the_look_is_told_where_no_portal_is_installed() {
    let portal = "org.freedesktop.portal.Desktop";
    if std::path::Path::new("/usr/share/dbus-1/services").join(format!("{portal}.service")).exists() {
        eprintln!("skipped: a portal is installed");
        return;
    }
    let Some(mut bridge) = Bridge::start("no-portal", (1920, 1080)) else {
        return;
    };
    let call = |bridge: &mut Bridge, args: &[&str]| {
        let child = on_the_bus(bridge, "busctl", &[&["--user", "call"], args].concat())?;
        Some(said(bridge, child))
    };
    let read = [portal, "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings", "ReadOne", "ss"];
    let layout = [&read[..], &["org.gnome.desktop.wm.preferences", "button-layout"]].concat();
    let mut told = String::new();
    for _ in 0..20 {
        let Some(now) = call(&mut bridge, &layout) else {
            return;
        };
        told = now;
        if !told.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(told.starts_with("v s \""), "{told}");
    // And it is among those the bus starts, where GTK looks first.
    let bus = "org.freedesktop.DBus";
    let names = call(&mut bridge, &[bus, "/org/freedesktop/DBus", bus, "ListActivatableNames"]).unwrap();
    assert!(names.contains(portal), "{names}");

    // One installed since: it has its name from the next app on.
    let services = bridge.folder.join("dbus-1/services");
    std::fs::create_dir_all(&services).unwrap();
    let started = bridge.folder.join("started");
    std::fs::write(services.join(format!("{portal}.service")), format!("[D-BUS Service]\nName={portal}\nExec=/bin/touch {}\n", started.display())).unwrap();
    bridge.open("nothing");
    let owned = [bus, "/org/freedesktop/DBus", bus, "NameHasOwner", "s", portal];
    let given_up = (0..20).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(200));
        call(&mut bridge, &owned).unwrap() == "b false"
    });
    assert!(given_up, "the portal's name is still held");
    // And is the one that is started, not what stood in for it.
    let start = ["--user", "call", bus, "/org/freedesktop/DBus", bus, "StartServiceByName", "su", portal, "0"];
    let mut asked = on_the_bus(&bridge, "busctl", &start).unwrap();
    bridge.until("the installed portal started", |_| started.exists().then_some(()));
    let _ = asked.kill();
    let _ = asked.wait();
}

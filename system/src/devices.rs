//! The devices connected to the machine that the bar shows beside its own
//! battery: game controllers, and Bluetooth keyboards, mice, headphones
//! and speakers, each with its battery where it has one. And whether a
//! controller is being played with, which keeps the screen from dimming
//! as a key or the pointer does.
//!
//! In `devices`, tabs between a line's fields:
//!
//!   used     N                         goes up while a controller is used
//!   device   KIND  BATTERY  CHARGING 0|1  NAME
//!
//! KIND is `controller`, `keyboard`, `mouse`, `headphones`, `speaker`,
//! `phone` or `bluetooth` (anything else Bluetooth connects). BATTERY is
//! how full it is, -1 where it says nothing.
//!
//! Where it comes from:
//!
//!   /sys/class/power_supply   the batteries the kernel's drivers read off
//!                             a device (`scope` "Device": a DualSense, a
//!                             Joy-Con, an Apple mouse), not the computer's
//!   /sys/class/input/js*      controllers, with a battery or without
//!                             (an Xbox pad on a cable)
//!   bluetooth                 what `bluetooth.rs` says of each device
//!                             connected: BlueZ's icon and battery
//!
//! One device found more than one way (a DualSense over Bluetooth is all
//! three) is one line: the same Bluetooth address, or the same device.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::files;

const SUPPLIES: &str = "/sys/class/power_supply";
const INPUTS: &str = "/sys/class/input";
const DEVICES: &str = "/dev/input";

/// How often what is connected is looked at.
const EVERY: Duration = Duration::from_secs(2);

/// How far a stick goes before it counts as used, of 32767: a worn stick
/// that drifts sends small movements for ever, and must not keep the
/// screen on.
const PUSHED: i16 = 16000;

#[derive(Debug, Clone, PartialEq)]
pub struct Device {
    pub kind: String,
    pub battery: i32,
    pub charging: bool,
    pub name: String,
    /// Its Bluetooth address, lower case, where it has one.
    address: String,
    /// The device in `/sys/devices` it is (a HID device), where known.
    node: Option<PathBuf>,
}

pub fn start() {
    let used = Arc::new(AtomicU64::new(0));
    let watched: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    std::thread::spawn(move || loop {
        watch_controllers(Path::new(DEVICES), &used, &watched);
        let bluetooth = fs::read_to_string(Path::new(files::FOLDER).join("bluetooth")).unwrap_or_default();
        let found = devices(Path::new(SUPPLIES), Path::new(INPUTS), &bluetooth);
        files::say("devices", &lines(used.load(Ordering::Relaxed), &found));
        std::thread::sleep(EVERY);
    });
}

pub fn lines(used: u64, devices: &[Device]) -> Vec<String> {
    let mut lines = vec![format!("used\t{used}")];
    for device in devices {
        lines.push(format!(
            "device\t{}\t{}\t{}\t{}",
            device.kind,
            device.battery,
            u8::from(device.charging),
            device.name.replace(['\t', '\n'], " ")
        ));
    }
    lines
}

/// Everything connected, from the batteries, the controllers and what
/// Bluetooth says, each device once.
pub fn devices(supplies: &Path, inputs: &Path, bluetooth: &str) -> Vec<Device> {
    let mut found: Vec<Device> = Vec::new();
    for device in batteries(supplies).into_iter().chain(controllers(inputs)) {
        add(&mut found, device);
    }
    for device in paired(bluetooth) {
        add(&mut found, device);
    }
    found
}

/// `device` among `found`: as it is, or told to the one it is already.
fn add(found: &mut Vec<Device>, device: Device) {
    let same = found.iter_mut().find(|known| {
        (!device.address.is_empty() && known.address == device.address)
            || (device.node.is_some() && known.node == device.node)
    });
    let Some(known) = same else {
        found.push(device);
        return;
    };
    // A controller is one whichever way it was seen.
    if known.kind == "bluetooth" || (device.kind == "controller" && known.kind != "controller") {
        known.kind = device.kind;
    }
    if known.battery < 0 {
        known.battery = device.battery;
        known.charging = device.charging;
    }
    // Bluetooth's name is the one it was paired as ("DualSense Wireless
    // Controller"); a driver's is often its chip's.
    if !device.address.is_empty() && !device.name.is_empty() && device.node.is_none() {
        known.name = device.name;
    }
    if known.address.is_empty() {
        known.address = device.address;
    }
}

/// The batteries of devices, not of the computer (`scope` "Device").
fn batteries(supplies: &Path) -> Vec<Device> {
    let mut found = Vec::new();
    for (name, path) in folders(supplies) {
        if line(&path.join("scope")) != "Device" || line(&path.join("type")) != "Battery" {
            continue;
        }
        let battery = line(&path.join("capacity"))
            .parse()
            .unwrap_or_else(|_| level(&line(&path.join("capacity_level"))));
        let status = line(&path.join("status"));
        let node = fs::canonicalize(path.join("device")).ok();
        let model = line(&path.join("model_name"));
        let kind = node.as_deref().map_or("bluetooth".to_string(), kind_of);
        found.push(Device {
            kind,
            battery,
            charging: status == "Charging" || status == "Full",
            name: if model.is_empty() { input_name(node.as_deref()) } else { model },
            address: address_in(&name),
            node,
        });
    }
    found
}

/// Controllers the kernel gave a joystick (`jsN`), with a battery or not.
fn controllers(inputs: &Path) -> Vec<Device> {
    let mut found = Vec::new();
    for (name, path) in folders(inputs) {
        if !name.starts_with("js") {
            continue;
        }
        // jsN → its input device → the device that is the controller.
        let Ok(input) = fs::canonicalize(path.join("device")) else {
            continue;
        };
        found.push(Device {
            kind: "controller".into(),
            battery: -1,
            charging: false,
            name: line(&input.join("name")),
            address: address_in(&line(&input.join("uniq"))),
            node: input.parent().map(Path::to_path_buf),
        });
    }
    found
}

/// The Bluetooth devices connected, as `bluetooth.rs` says them.
fn paired(text: &str) -> Vec<Device> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.first() != Some(&"device") || fields.len() < 5 || fields[3] != "1" {
                return None;
            }
            let icon = fields.get(5).copied().unwrap_or("");
            Some(Device {
                kind: from_icon(icon).into(),
                battery: fields.get(6).and_then(|b| b.trim().parse().ok()).unwrap_or(-1),
                charging: false,
                name: fields[4].to_string(),
                address: fields[1].to_lowercase(),
                node: None,
            })
        })
        .collect()
}

/// BlueZ's icon name, as a kind.
fn from_icon(icon: &str) -> &'static str {
    match icon {
        "input-gaming" => "controller",
        "input-keyboard" => "keyboard",
        "input-mouse" | "input-tablet" => "mouse",
        "audio-headset" | "audio-headphones" => "headphones",
        "audio-card" | "audio-speakers" => "speaker",
        "phone" => "phone",
        _ => "bluetooth",
    }
}

/// What the HID device at `node` is, by the inputs the kernel made of it:
/// a joystick is a controller, else a pointer a mouse, else a keyboard.
fn kind_of(node: &Path) -> String {
    let mut handlers = Vec::new();
    for (_, input) in folders(&node.join("input")) {
        for (handler, _) in folders(&input) {
            handlers.push(handler);
        }
    }
    let has = |prefix: &str| handlers.iter().any(|h| h.starts_with(prefix));
    if has("js") {
        "controller"
    } else if has("mouse") {
        "mouse"
    } else if has("event") {
        "keyboard"
    } else {
        "bluetooth"
    }
    .into()
}

/// The name of the first input made of the device at `node`.
fn input_name(node: Option<&Path>) -> String {
    let Some(node) = node else { return String::new() };
    folders(&node.join("input"))
        .into_iter()
        .map(|(_, input)| line(&input.join("name")))
        .find(|name| !name.is_empty())
        .unwrap_or_default()
}

/// `capacity_level`, for a battery that gives no number.
fn level(said: &str) -> i32 {
    match said {
        "Full" => 100,
        "High" => 75,
        "Normal" => 50,
        "Low" => 20,
        "Critical" => 5,
        _ => -1,
    }
}

/// A Bluetooth address in `text` (`ps-controller-battery-50:ee:32:03:d9:07`,
/// a controller's `uniq`), lower case; "" where there is none.
fn address_in(text: &str) -> String {
    if !text.is_ascii() || text.len() < 17 {
        return String::new();
    }
    (0..=text.len() - 17)
        .map(|at| &text[at..at + 17])
        .find(|part| {
            part.char_indices().all(|(i, c)| {
                if i % 3 == 2 {
                    c == ':'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
        })
        .map(str::to_lowercase)
        .unwrap_or_default()
}

/// Read every controller in `devices` (`/dev/input/jsN`) that is not read
/// already, each in a thread of its own until it is unplugged: a button
/// pressed, or a stick pushed well over, moves `used` on.
fn watch_controllers(devices: &Path, used: &Arc<AtomicU64>, watched: &Arc<Mutex<Vec<String>>>) {
    for (name, path) in folders(devices) {
        if !name.starts_with("js") {
            continue;
        }
        let Ok(mut list) = watched.lock() else { return };
        if list.contains(&name) {
            continue;
        }
        let Ok(file) = fs::File::open(&path) else { continue };
        list.push(name.clone());
        let used = used.clone();
        let watched = watched.clone();
        std::thread::spawn(move || {
            read_controller(file, &used);
            if let Ok(mut list) = watched.lock() {
                list.retain(|known| *known != name);
            }
        });
    }
}

/// The events of one joystick, until it is gone.
fn read_controller(mut file: impl Read, used: &AtomicU64) {
    let mut event = [0u8; 8];
    while file.read_exact(&mut event).is_ok() {
        if counts(&event) {
            used.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Whether a joystick event (`struct js_event`: time, value, type,
/// number) is somebody playing: a button pressed, a stick pushed over
/// `PUSHED`. Not the state the driver says as it is opened (`JS_EVENT_INIT`).
fn counts(event: &[u8; 8]) -> bool {
    let value = i16::from_le_bytes([event[4], event[5]]);
    match event[6] {
        1 => value != 0,
        2 => value.unsigned_abs() >= PUSHED as u16,
        _ => false,
    }
}

fn folders(path: &Path) -> Vec<(String, PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    all.sort();
    all
}

fn line(path: &Path) -> String {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn put(folder: &Path, fields: &[(&str, &str)]) {
        fs::create_dir_all(folder).unwrap();
        for (name, value) in fields {
            fs::write(folder.join(name), format!("{value}\n")).unwrap();
        }
    }

    /// A machine with its own battery, a DualSense over Bluetooth (a
    /// battery, a joystick, a touchpad), an Xbox pad on a cable and
    /// Bluetooth earbuds.
    fn machine(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("saule-devices-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (supplies, inputs, sys) = (root.join("supply"), root.join("input"), root.join("sys"));
        put(&supplies.join("BAT0"), &[("type", "Battery"), ("scope", "System"), ("capacity", "90")]);

        let pad = sys.join("0005:054C:0CE6.0005");
        put(&pad.join("input/input20"), &[("name", "DualSense Wireless Controller"), ("uniq", "50:ee:32:03:d9:07")]);
        fs::create_dir_all(pad.join("input/input20/js0")).unwrap();
        fs::create_dir_all(pad.join("input/input20/event20")).unwrap();
        put(&pad.join("input/input21"), &[("name", "DualSense Wireless Controller Touchpad")]);
        fs::create_dir_all(pad.join("input/input21/mouse2")).unwrap();
        let battery = supplies.join("ps-controller-battery-50:ee:32:03:d9:07");
        put(&battery, &[("type", "Battery"), ("scope", "Device"), ("capacity", "85"), ("status", "Discharging")]);
        symlink(&pad, battery.join("device")).unwrap();
        fs::create_dir_all(inputs.join("js0")).unwrap();
        symlink(pad.join("input/input20"), inputs.join("js0/device")).unwrap();

        let xbox = sys.join("usb1/1-2/1-2:1.0");
        put(&xbox.join("input/input30"), &[("name", "Microsoft X-Box 360 pad"), ("uniq", "")]);
        fs::create_dir_all(inputs.join("js1")).unwrap();
        symlink(xbox.join("input/input30"), inputs.join("js1/device")).unwrap();
        (root, supplies, inputs)
    }

    const BLUETOOTH: &str = "radio on\nscanning 0\n\
        device\t50:EE:32:03:D9:07\t1\t1\tDualSense Wireless Controller\tinput-gaming\t-1\n\
        device\tAA:BB:CC:DD:EE:01\t1\t1\tBuds\taudio-headset\t70\n\
        device\tAA:BB:CC:DD:EE:02\t1\t0\tOld Speaker\taudio-card\t-1\n";

    #[test]
    fn each_device_once_with_its_battery_and_never_the_computer_s() {
        let (root, supplies, inputs) = machine("each");
        let found = devices(&supplies, &inputs, BLUETOOTH);
        let said: Vec<(&str, i32, &str)> =
            found.iter().map(|d| (d.kind.as_str(), d.battery, d.name.as_str())).collect();
        assert_eq!(
            said,
            vec![
                ("controller", 85, "DualSense Wireless Controller"),
                ("controller", -1, "Microsoft X-Box 360 pad"),
                ("headphones", 70, "Buds"),
            ]
        );
        assert_eq!(
            lines(3, &found)[..2],
            ["used\t3".to_string(), "device\tcontroller\t85\t0\tDualSense Wireless Controller".to_string()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_device_is_told_by_what_the_kernel_made_of_it() {
        assert_eq!(from_icon("input-keyboard"), "keyboard");
        assert_eq!(from_icon("audio-card"), "speaker");
        assert_eq!(from_icon("camera-video"), "bluetooth");
        assert_eq!(level("Low"), 20);
        assert_eq!(address_in("ps-controller-battery-50:EE:32:03:d9:07"), "50:ee:32:03:d9:07");
        assert_eq!(address_in("hid-50:ee:32:03:d9:07-battery"), "50:ee:32:03:d9:07");
        assert_eq!(address_in("BAT0"), "");
    }

    #[test]
    fn a_button_or_a_stick_pushed_well_over_is_playing_and_drift_is_not() {
        let event = |value: i16, kind: u8| {
            let v = value.to_le_bytes();
            [0, 0, 0, 0, v[0], v[1], kind, 0]
        };
        assert!(counts(&event(1, 1)));
        assert!(!counts(&event(0, 1)));
        assert!(counts(&event(-30000, 2)));
        assert!(!counts(&event(3000, 2)));
        // As the joystick is opened: its state, not somebody playing.
        assert!(!counts(&event(1, 0x81)));
        let used = AtomicU64::new(0);
        let mut stream = Vec::new();
        for e in [event(1, 0x81), event(2000, 2), event(1, 1), event(0, 1), event(32000, 2)] {
            stream.extend_from_slice(&e);
        }
        read_controller(&stream[..], &used);
        assert_eq!(used.load(Ordering::Relaxed), 2);
    }
}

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
//! `phone`, `bluetooth` (anything else Bluetooth connects) or `usb`
//! (anything else plugged in). BATTERY is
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
//!   /sys/bus/usb/devices      what is plugged in by USB: keyboards and
//!                             mice (and their receivers), headsets and
//!                             speakers, phones, anything else that can be
//!                             taken out (`usb`); not hubs, the Bluetooth
//!                             radio, the computer's own camera or its
//!                             built-in keyboard, nor drives (`disks.rs`)
//!
//! One device found more than one way (a DualSense over Bluetooth is all
//! three, a mouse's receiver is a USB device with the mouse's battery
//! under it) is one line: the same Bluetooth address, or the same device
//! or one within it.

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
const USB: &str = "/sys/bus/usb/devices";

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
        let found = devices(Path::new(SUPPLIES), Path::new(INPUTS), Path::new(USB), &bluetooth);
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

/// Everything connected, from the batteries, the controllers, what is
/// plugged in by USB and what Bluetooth says, each device once.
pub fn devices(supplies: &Path, inputs: &Path, usb: &Path, bluetooth: &str) -> Vec<Device> {
    let mut found: Vec<Device> = Vec::new();
    for device in batteries(supplies).into_iter().chain(controllers(inputs)).chain(plugged(usb)) {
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
        (!device.address.is_empty() && known.address == device.address) || within(&known.node, &device.node)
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

/// Whether one of two devices is the other, or within it (a receiver's
/// mouse, a pad's battery).
fn within(a: &Option<PathBuf>, b: &Option<PathBuf>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.starts_with(b) || b.starts_with(a),
        _ => false,
    }
}

/// What is plugged in by USB (`/sys/bus/usb/devices`), as the bar shows
/// it: see the list at the top.
fn plugged(usb: &Path) -> Vec<Device> {
    let mut found = Vec::new();
    for (name, path) in folders(usb) {
        // Its interfaces ("1-2:1.0") and the hubs inside the computer
        // ("usb1") are not devices of their own.
        if name.starts_with("usb") || name.contains(':') {
            continue;
        }
        let Ok(node) = fs::canonicalize(&path) else { continue };
        let removable = line(&node.join("removable"));
        let product = line(&node.join("product"));
        if removable == "fixed" || line(&node.join("bDeviceClass")) == "09" || product.contains("Internal") {
            continue;
        }
        let Some(kind) = usb_kind(&node, &product, removable == "removable") else { continue };
        let name = if product.is_empty() { line(&node.join("manufacturer")) } else { product };
        found.push(Device { kind, battery: -1, charging: false, name, address: String::new(), node: Some(node) });
    }
    found
}

/// What the USB device at `node` is, by its interfaces; None for what is
/// not shown. Anything not known is shown only where the port says it
/// can be taken out, so a laptop's own fingerprint reader is not.
fn usb_kind(node: &Path, product: &str, removable: bool) -> Option<String> {
    // Each interface: class, subclass, protocol, what it says it is.
    let interfaces: Vec<(String, String, String, String, PathBuf)> = folders(node)
        .into_iter()
        .filter(|(name, path)| name.contains(':') && path.join("bInterfaceClass").exists())
        .map(|(_, path)| {
            let get = |field: &str| line(&path.join(field));
            (get("bInterfaceClass"), get("bInterfaceSubClass"), get("bInterfaceProtocol"), get("interface"), path)
        })
        .collect();
    let has = |class: &str| interfaces.iter().any(|i| i.0 == class);
    let lower = product.to_lowercase();
    // The Bluetooth radio: its devices are said by Bluetooth.
    if has("e0") || line(&node.join("bDeviceClass")) == "e0" {
        return None;
    }
    // A phone: pictures (PTP, MTP), Android's debugging, an iPhone.
    let android = interfaces.iter().any(|i| (i.0 == "ff" && i.1 == "42") || i.3.contains("MTP"));
    if has("06") || android || lower.contains("iphone") || lower.contains("ipad") {
        return Some("phone".into());
    }
    if has("03") {
        // By the inputs the kernel made of it: a touchscreen is the
        // computer's own; a pad a controller.
        let mut kinds = Vec::new();
        for interface in &interfaces {
            for (hid, path) in folders(&interface.4) {
                if !hid.starts_with("0003:") {
                    continue;
                }
                let names = input_name(Some(&path)).to_lowercase();
                if names.contains("touchscreen") || names.contains("touch screen") {
                    return None;
                }
                kinds.push(kind_of(&path));
            }
        }
        if kinds.iter().any(|k| k == "controller") {
            return Some("controller".into());
        }
        if lower.contains("mouse") {
            return Some("mouse".into());
        }
        if lower.contains("keyboard") {
            return Some("keyboard".into());
        }
        // A keyboard's or a mouse's own way of saying so: its first, as a
        // receiver and a gaming mouse both have the two.
        let boot = interfaces.iter().find(|i| i.0 == "03" && i.1 == "01");
        match boot.map(|i| i.2.as_str()) {
            Some("01") => return Some("keyboard".into()),
            Some("02") => return Some("mouse".into()),
            _ => {}
        }
        // A headset's buttons are a keyboard to the kernel: it is a headset.
        if !has("01") && kinds.iter().any(|k| k == "mouse") {
            return Some("mouse".into());
        }
        if !has("01") && kinds.iter().any(|k| k == "keyboard") {
            return Some("keyboard".into());
        }
    }
    // A camera's microphone is not a headset.
    if has("01") && !has("0e") {
        let heard = ["head", "buds", "earphone", "airpods"];
        let kind = if heard.iter().any(|word| lower.contains(word)) { "headphones" } else { "speaker" };
        return Some(kind.into());
    }
    // A drive is in the bar as the drives (`disks.rs`).
    if has("08") || !removable {
        return None;
    }
    Some("usb".into())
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

/// What Shine calls the controller it makes for a touchscreen
/// (`saule-shine/src/touch_controller.rs`).
const TOUCH_CONTROLLER: &str = "Saule Touch Controller";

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
        // One drawn on the touchscreen: nobody connected it. And a pointer
        // that gives places (a VM's tablet, a KVM switch's), which the
        // kernel makes a joystick of too.
        let name = line(&input.join("name"));
        if name == TOUCH_CONTROLLER || !has_buttons(&line(&input.join("capabilities/key"))) {
            continue;
        }
        found.push(Device {
            kind: "controller".into(),
            battery: -1,
            charging: false,
            name,
            address: address_in(&line(&input.join("uniq"))),
            node: input.parent().map(Path::to_path_buf),
        });
    }
    found
}

/// Whether an input device's buttons (`capabilities/key`: hex words, the
/// highest first) are a controller's: a joystick's or a gamepad's, with no
/// mouse button or touch.
fn has_buttons(keys: &str) -> bool {
    const BTN_LEFT: usize = 0x110;
    const BTN_TOUCH: usize = 0x14a;
    // From a joystick's first button to just before a pen's.
    (0x120..0x140).any(|bit| has_key(keys, bit)) && !has_key(keys, BTN_LEFT) && !has_key(keys, BTN_TOUCH)
}

/// Whether `keys` (`capabilities/key`) has key or button `bit`.
fn has_key(keys: &str, bit: usize) -> bool {
    let words: Vec<u64> = keys.split_whitespace().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
    let at = bit / 64;
    at < words.len() && (words[words.len() - 1 - at] >> (bit % 64)) & 1 == 1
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

/// What the HID device at `node` is, by the inputs the kernel made of it
/// and their buttons: a joystick with a controller's buttons is a
/// controller (a pointer that gives places has a joystick too), else one
/// with a mouse's left button a mouse (the kernel makes no `mouseN` here:
/// `CONFIG_INPUT_MOUSEDEV` is off), else a keyboard.
fn kind_of(node: &Path) -> String {
    const BTN_LEFT: usize = 0x110;
    let mut handlers = Vec::new();
    let (mut controls, mut points) = (false, false);
    for (_, input) in folders(&node.join("input")) {
        let keys = line(&input.join("capabilities/key"));
        for (handler, _) in folders(&input) {
            if handler.starts_with("js") && has_buttons(&keys) {
                controls = true;
            }
            handlers.push(handler);
        }
        points |= has_key(&keys, BTN_LEFT);
    }
    let has = |prefix: &str| handlers.iter().any(|h| h.starts_with(prefix));
    if controls {
        "controller"
    } else if points || has("mouse") {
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

    /// The buttons an input device has, as the kernel lists them.
    fn buttons(input: &Path, keys: &str) {
        put(&input.join("capabilities"), &[("key", keys)]);
    }

    /// A machine with its own battery, a DualSense over Bluetooth (a
    /// battery, a joystick, a touchpad), an Xbox pad on a cable, Bluetooth
    /// earbuds, and a VM's pointer (a USB tablet: a joystick to the kernel).
    fn machine(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("saule-devices-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (supplies, inputs, sys) = (root.join("supply"), root.join("input"), root.join("sys"));
        put(&supplies.join("BAT0"), &[("type", "Battery"), ("scope", "System"), ("capacity", "90")]);

        let pad = sys.join("0005:054C:0CE6.0005");
        put(&pad.join("input/input20"), &[("name", "DualSense Wireless Controller"), ("uniq", "50:ee:32:03:d9:07")]);
        buttons(&pad.join("input/input20"), "7fdb000000000000 0 0 0 0");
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
        buttons(&xbox.join("input/input30"), "7cdb000000000000 0 0 0 0");
        fs::create_dir_all(inputs.join("js1")).unwrap();
        symlink(xbox.join("input/input30"), inputs.join("js1/device")).unwrap();

        let tablet = sys.join("usb2/2-1/2-1:1.0");
        put(&tablet.join("input/input40"), &[("name", "QEMU QEMU USB Tablet"), ("uniq", "")]);
        buttons(&tablet.join("input/input40"), "70000 0 0 0 0");
        fs::create_dir_all(inputs.join("js2")).unwrap();
        symlink(tablet.join("input/input40"), inputs.join("js2/device")).unwrap();
        (root, supplies, inputs)
    }

    const BLUETOOTH: &str = "radio on\nscanning 0\n\
        device\t50:EE:32:03:D9:07\t1\t1\tDualSense Wireless Controller\tinput-gaming\t-1\n\
        device\tAA:BB:CC:DD:EE:01\t1\t1\tBuds\taudio-headset\t70\n\
        device\tAA:BB:CC:DD:EE:02\t1\t0\tOld Speaker\taudio-card\t-1\n";

    #[test]
    fn each_device_once_with_its_battery_and_never_the_computer_s() {
        let (root, supplies, inputs) = machine("each");
        let found = devices(&supplies, &inputs, &root.join("no-usb"), BLUETOOTH);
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

    /// A USB device at `sys`/`path`, listed in `usb` as `name`, with its
    /// interfaces: (folder, class, subclass, protocol).
    fn usb_device(usb: &Path, sys: &Path, name: &str, fields: &[(&str, &str)], interfaces: &[(&str, &str, &str, &str)]) -> PathBuf {
        let node = sys.join(name);
        put(&node, fields);
        for (folder, class, sub, protocol) in interfaces {
            put(
                &node.join(folder),
                &[("bInterfaceClass", class), ("bInterfaceSubClass", sub), ("bInterfaceProtocol", protocol)],
            );
        }
        fs::create_dir_all(usb).unwrap();
        symlink(&node, usb.join(name)).unwrap();
        node
    }

    #[test]
    fn what_is_plugged_in_by_usb_is_shown_and_the_computer_s_own_is_not() {
        let root = std::env::temp_dir().join(format!("saule-devices-usb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (supplies, inputs, usb, sys) = (root.join("supply"), root.join("input"), root.join("usb"), root.join("sys/usb1"));
        let hid = |at: &Path, name: &str, handler: &str| {
            let input = at.join(format!("input/input-{handler}"));
            put(&input, &[("name", name)]);
            fs::create_dir_all(input.join(handler)).unwrap();
        };

        // A mouse's receiver: a keyboard's and a mouse's ways, and the
        // mouse itself under it with its battery.
        let receiver = usb_device(&usb, &sys, "1-1", &[("product", "USB Receiver"), ("removable", "removable")],
            &[("1-1:1.0", "03", "01", "01"), ("1-1:1.1", "03", "01", "02"), ("1-1:1.2", "03", "00", "00")]);
        hid(&receiver.join("1-1:1.0/0003:046D:C52B.0001"), "Logitech USB Receiver", "event5");
        hid(&receiver.join("1-1:1.1/0003:046D:C52B.0002"), "Logitech USB Receiver Mouse", "mouse0");
        let mouse = receiver.join("1-1:1.2/0003:046D:C52B.0003/0003:046D:4082.0004");
        hid(&mouse, "Logitech MX Master 3", "mouse1");
        let battery = supplies.join("hidpp_battery_0");
        put(&battery, &[("type", "Battery"), ("scope", "Device"), ("capacity", "55"), ("model_name", "MX Master 3")]);
        symlink(&mouse, battery.join("device")).unwrap();

        // A keyboard on a cable, a headset (its buttons a keyboard), a
        // phone, a stick, an Arduino, a hub.
        let keys = usb_device(&usb, &sys, "1-2", &[("product", "USB Keyboard"), ("removable", "unknown")], &[("1-2:1.0", "03", "01", "01")]);
        hid(&keys.join("1-2:1.0/0003:04D9:0006.0005"), "USB Keyboard", "event6");
        let headset = usb_device(&usb, &sys, "1-3", &[("product", "Jabra Evolve2 Headset"), ("removable", "removable")],
            &[("1-3:1.0", "01", "01", "00"), ("1-3:1.1", "01", "02", "00"), ("1-3:1.3", "03", "00", "00")]);
        hid(&headset.join("1-3:1.3/0003:0B0E:24C8.0006"), "Jabra Evolve2", "event7");
        usb_device(&usb, &sys, "2-1", &[("product", "Pixel 7"), ("removable", "removable")], &[("2-1:1.0", "06", "01", "01")]);
        usb_device(&usb, &sys, "2-2", &[("product", "Flash Disk"), ("removable", "removable")], &[("2-2:1.0", "08", "06", "50")]);
        usb_device(&usb, &sys, "2-3", &[("product", "Arduino Uno"), ("removable", "removable")], &[("2-3:1.0", "02", "02", "01")]);
        usb_device(&usb, &sys, "2-4", &[("product", "USB2.0 Hub"), ("bDeviceClass", "09"), ("removable", "removable")], &[]);

        // The computer's own: the camera, the Bluetooth radio, a
        // fingerprint reader, a touchscreen, a Mac's keyboard.
        usb_device(&usb, &sys, "1-5", &[("product", "Integrated_Webcam_HD"), ("removable", "unknown")],
            &[("1-5:1.0", "0e", "01", "00"), ("1-5:1.2", "01", "01", "00")]);
        usb_device(&usb, &sys, "1-4", &[("bDeviceClass", "e0"), ("removable", "unknown")], &[("1-4:1.0", "e0", "01", "01")]);
        usb_device(&usb, &sys, "1-7", &[("product", "Fingerprint"), ("removable", "unknown")], &[("1-7:1.0", "ff", "10", "ff")]);
        let touch = usb_device(&usb, &sys, "1-8", &[("product", "ELAN"), ("removable", "unknown")], &[("1-8:1.0", "03", "00", "00")]);
        hid(&touch.join("1-8:1.0/0003:04F3:2494.0008"), "ELAN Touchscreen", "event9");
        usb_device(&usb, &sys, "1-9", &[("product", "Apple Internal Keyboard / Trackpad"), ("removable", "unknown")], &[("1-9:1.0", "03", "01", "01")]);
        usb_device(&usb, &sys, "1-10", &[("product", "Webcam"), ("removable", "fixed")], &[("1-10:1.0", "03", "01", "02")]);
        // A pointer that gives places, as a VM's: a joystick to the
        // kernel, with a mouse's buttons.
        let tablet = usb_device(&usb, &sys, "1-11", &[("product", "QEMU USB Tablet"), ("removable", "unknown")], &[("1-11:1.0", "03", "00", "00")]);
        let pointer = tablet.join("1-11:1.0/0003:0627:0001.0009");
        // Without a `mouseN`: the kernel here makes none.
        hid(&pointer, "QEMU QEMU USB Tablet", "event12");
        let input = pointer.join("input/input-event12");
        fs::create_dir_all(input.join("js0")).unwrap();
        buttons(&input, "1f0000 0 0 0 0");
        // A mouse on a cable, likewise.
        let wired = usb_device(&usb, &sys, "1-12", &[("product", "USB Optical Mouse"), ("removable", "removable")], &[("1-12:1.0", "03", "01", "02")]);
        let wired = wired.join("1-12:1.0/0003:046D:C077.000A");
        hid(&wired, "Logitech USB Optical Mouse", "event13");
        buttons(&wired.join("input/input-event13"), "1f0000 0 0 0 0");
        fs::create_dir_all(usb.join("usb1")).unwrap();
        fs::create_dir_all(usb.join("1-1:1.0")).unwrap();

        let found = devices(&supplies, &inputs, &usb, "");
        let said: Vec<(&str, i32, &str)> = found.iter().map(|d| (d.kind.as_str(), d.battery, d.name.as_str())).collect();
        assert_eq!(
            said,
            vec![
                ("mouse", 55, "MX Master 3"),
                ("mouse", -1, "QEMU USB Tablet"),
                ("mouse", -1, "USB Optical Mouse"),
                ("keyboard", -1, "USB Keyboard"),
                ("headphones", -1, "Jabra Evolve2 Headset"),
                ("phone", -1, "Pixel 7"),
                ("usb", -1, "Arduino Uno"),
            ]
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

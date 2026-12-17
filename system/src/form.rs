//! What the machine is used as: a tablet or a computer with a keyboard.
//!
//! The window manager lays itself out for it (a tablet's apps fill the
//! screen and are touched, not pointed at), from the file `form`:
//!
//!   form      tablet | laptop
//!   device    tablet | computer   what the machine itself is: a tablet's
//!                                 buttons (power, volume, rotation) stay
//!                                 a tablet's whichever the form
//!   touch     yes | no       a touchscreen is there
//!   keyboard  yes | no       a keyboard with letters is there
//!   pointer   yes | no       a mouse or touchpad is there
//!
//! A tablet is what the firmware says is one (DMI chassis type 30, a
//! tablet, or 32, a detachable with its keyboard off), or a machine with a
//! touchscreen and no keyboard of its own. A mouse (or touchpad) and a
//! keyboard plugged in together, by USB or Bluetooth, make a tablet a
//! laptop (windows to point at) until one is taken out again. One of them
//! alone is an accessory, and leaves it a tablet, as an iPad's does: a
//! keyboard to type on, a mouse to point with. So is a game controller,
//! whatever else it says it is: a PlayStation one's touchpad is not one
//! plugged in, nor is the mouse and keyboard a Steam one can be. The devices are looked at again every
//! few seconds. `SAULE_FORM=tablet` (or `laptop`), in
//! this program's environment, says which whatever the machine is, for
//! trying the tablet's layout on a computer.

use std::fs;
use std::time::Duration;

use crate::files;

const DEVICES: &str = "/proc/bus/input/devices";
const CHASSIS: &str = "/sys/class/dmi/id/chassis_type";
const EVERY: Duration = Duration::from_secs(3);

/// Say the form now, and again whenever it changes.
pub fn watch() {
    std::thread::spawn(|| {
        loop {
            say();
            std::thread::sleep(EVERY);
        }
    });
}

fn say() {
    let devices = fs::read_to_string(DEVICES).unwrap_or_default();
    let found = inputs(&devices);
    let chassis = fs::read_to_string(CHASSIS)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok());
    let asked = std::env::var("SAULE_FORM").ok();
    let device = device_of(asked.as_deref(), chassis, &found);
    let form = form_of(asked.as_deref(), device, &found);
    let yes = |b: bool| if b { "yes" } else { "no" };
    files::say(
        "form",
        &[
            format!("form {form}"),
            format!("device {device}"),
            format!("touch {}", yes(found.touch)),
            format!("keyboard {}", yes(found.keyboard)),
            format!("plugged-keyboard {}", yes(found.plugged_keyboard)),
            format!("pointer {}", yes(found.pointer)),
        ],
    );
}

#[derive(Debug, Default, PartialEq)]
struct Inputs {
    touch: bool,
    /// Any keyboard with letters, plugged in or built in.
    keyboard: bool,
    /// A keyboard of the machine's own (a laptop's, on its i8042).
    built_in_keyboard: bool,
    /// A keyboard plugged in (USB, Bluetooth): not the machine's own, and
    /// not the keys a mouse's receiver says it has (a gaming mouse's
    /// side buttons come as a keyboard of the same vendor and product),
    /// nor a game controller's.
    plugged_keyboard: bool,
    /// A mouse or a touchpad, not a game controller's.
    pointer: bool,
}

/// What the machine is: a tablet (asked for, or so its firmware says, or a
/// touchscreen and no keyboard of its own) or a computer.
fn device_of(asked: Option<&str>, chassis: Option<u32>, found: &Inputs) -> &'static str {
    match asked {
        Some("tablet") => return "tablet",
        Some("laptop") => return "computer",
        _ => {}
    }
    let tablet_body = matches!(chassis, Some(30) | Some(32));
    if tablet_body || (found.touch && !found.built_in_keyboard) {
        "tablet"
    } else {
        "computer"
    }
}

/// How it is used: a tablet, unless a mouse or touchpad and a keyboard
/// are both there. Asked for, it is what is asked, whatever is there.
fn form_of(asked: Option<&str>, device: &str, found: &Inputs) -> &'static str {
    match asked {
        Some("tablet") => return "tablet",
        Some("laptop") => return "laptop",
        _ => {}
    }
    if device == "tablet" && !(found.pointer && found.plugged_keyboard) {
        "tablet"
    } else {
        "laptop"
    }
}

/// Whether `/proc/bus/input/devices` lists a touchscreen (a device that
/// reports where on the screen it is touched: INPUT_PROP_DIRECT with
/// absolute positions), and a keyboard (keys A, Z and the space bar).
fn inputs(devices: &str) -> Inputs {
    let mut found = Inputs::default();
    // Which device each mouse is, and each keyboard not the machine's
    // own, with which part of its USB device it is: a keyboard that is a
    // mouse's is not one.
    let mut mice: Vec<(String, u32)> = Vec::new();
    let mut keyboards: Vec<(String, String, u32)> = Vec::new();
    // Those of each mouse and touchpad, and of each game controller,
    // which lists its touchpad as a device beside its buttons.
    let mut pointers: Vec<String> = Vec::new();
    let mut controllers: Vec<String> = Vec::new();
    for device in devices.split("\n\n") {
        let first = device.lines().next().unwrap_or("");
        let maker = first
            .split_whitespace()
            .filter(|w| w.starts_with("Vendor=") || w.starts_with("Product="))
            .collect::<Vec<_>>()
            .join(" ");
        // Where it is plugged in, and which of its USB device's parts
        // (interfaces) it is, as `Phys=usb-0000:00:14.0-1/input0` ends; 0
        // where it says nothing. One over Bluetooth says the radio there,
        // and its own address as `Uniq`.
        let line = |name: &str| device.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("").trim();
        let phys = line("P: Phys=");
        let (socket, part) = phys.rsplit_once("/input").unwrap_or((phys, "0"));
        let part = part.parse::<u32>().unwrap_or(0);
        let one = format!("{maker} {socket} {}", line("U: Uniq="));
        let bits = |name: &str| -> Vec<u64> {
            device
                .lines()
                .find_map(|l| l.strip_prefix(&format!("B: {name}=")))
                .map(|words| {
                    // Highest word first; word i holds bits 64·i on.
                    words
                        .split_whitespace()
                        .rev()
                        .map(|w| u64::from_str_radix(w, 16).unwrap_or(0))
                        .collect()
                })
                .unwrap_or_default()
        };
        let has = |words: &[u64], bit: usize| words.get(bit / 64).is_some_and(|w| w >> (bit % 64) & 1 == 1);
        const PROP_DIRECT: usize = 1;
        const ABS_X: usize = 0x00;
        const ABS_MT_POSITION_X: usize = 0x35;
        const KEY_A: usize = 30;
        const KEY_Z: usize = 44;
        const KEY_SPACE: usize = 57;
        const REL_X: usize = 0x00;
        const REL_Y: usize = 0x01;
        const BTN_LEFT: usize = 0x110;
        const BTN_TOOL_FINGER: usize = 0x145;
        // A joystick's first button to a gamepad's last.
        const BTN_JOYSTICK: usize = 0x120;
        const BTN_GAMEPAD_END: usize = 0x140;
        let (prop, abs, key, rel) = (bits("PROP"), bits("ABS"), bits("KEY"), bits("REL"));
        let direct = has(&prop, PROP_DIRECT);
        if direct && (has(&abs, ABS_MT_POSITION_X) || has(&abs, ABS_X)) {
            found.touch = true;
        }
        let types = has(&key, KEY_A) && has(&key, KEY_Z) && has(&key, KEY_SPACE);
        if types {
            found.keyboard = true;
            // The i8042 port: a laptop's own keyboard.
            if first.contains("Bus=0011") {
                found.built_in_keyboard = true;
            } else {
                keyboards.push((maker.clone(), one.clone(), part));
            }
        }
        // A mouse moves by steps and has a left button; a touchpad is
        // a surface that is not the screen, felt with fingers.
        let mouse = has(&rel, REL_X) && has(&rel, REL_Y) && has(&key, BTN_LEFT);
        let touchpad = !direct && has(&abs, ABS_X) && has(&key, BTN_TOOL_FINGER);
        if mouse || touchpad {
            pointers.push(maker.clone());
        } else if !direct && !types && (BTN_JOYSTICK..BTN_GAMEPAD_END).any(|b| has(&key, b)) {
            controllers.push(maker.clone());
        }
        if mouse {
            mice.push((one, part));
        }
    }
    let of_controller = |maker: &String| !maker.is_empty() && controllers.contains(maker);
    found.pointer = pointers.iter().any(|p| !of_controller(p));
    // A keyboard and a mouse on one receiver list the keyboard first; a
    // mouse whose side buttons are a keyboard's keys lists itself first.
    let of_mouse = |one: &String, part: u32| mice.iter().any(|(m, at)| m == one && *at <= part);
    found.plugged_keyboard = keyboards
        .iter()
        .any(|(maker, one, part)| maker.is_empty() || !(of_mouse(one, *part) || of_controller(maker)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLET: &str = "I: Bus=0018 Vendor=0000 Product=0000 Version=0000
N: Name=\"silead_ts\"
B: PROP=2
B: EV=b
B: KEY=400 0 0 0 0 0
B: ABS=6608000 3

I: Bus=0019 Vendor=0000 Product=0001 Version=0000
N: Name=\"Power Button\"
B: PROP=0
B: EV=3
B: KEY=10000000000000 0
";

    const KEYBOARD: &str = "I: Bus=0011 Vendor=0001 Product=0001 Version=ab41
N: Name=\"AT Translated Set 2 keyboard\"
B: PROP=0
B: EV=120013
B: KEY=402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe
";

    const MOUSE: &str = "I: Bus=0003 Vendor=331a Product=5030 Version=0110
N: Name=\"Telink Zircon 660 Mouse\"
B: PROP=0
B: EV=17
B: KEY=1f0000 0 0 0 0
B: REL=1943
B: MSC=10
";

    // A DualShock 4 as hid-playstation lists it: its buttons and sticks,
    // its motion sensors, its touchpad.
    const DUALSHOCK: &str = "I: Bus=0005 Vendor=054c Product=05c4 Version=8100
N: Name=\"Wireless Controller\"
H: Handlers=event12 js0
B: PROP=0
B: EV=20000b
B: KEY=7fdb000000000000 0 0 0 0
B: ABS=3003f

I: Bus=0005 Vendor=054c Product=05c4 Version=8100
N: Name=\"Wireless Controller Motion Sensors\"
H: Handlers=event13
B: PROP=40
B: EV=19
B: ABS=3f
B: MSC=20

I: Bus=0005 Vendor=054c Product=05c4 Version=8100
N: Name=\"Wireless Controller Touchpad\"
H: Handlers=event14 mouse0
B: PROP=5
B: EV=b
B: KEY=2420 10000 0 0 0 0
B: ABS=260800000000003
";

    // An Xbox controller (xpad).
    const XBOX: &str = "I: Bus=0003 Vendor=045e Product=028e Version=0114
N: Name=\"Microsoft X-Box 360 pad\"
H: Handlers=event12 js0
B: PROP=0
B: EV=20000b
B: KEY=7cdb000000000000 0 0 0 0
B: ABS=3003f
";

    // A touchpad of its own, plugged in.
    const TOUCHPAD: &str = "I: Bus=0003 Vendor=046d Product=4011 Version=0111
N: Name=\"Logitech Touchpad\"
H: Handlers=event15 mouse1
B: PROP=5
B: EV=b
B: KEY=e520 10000 0 0 0 0
B: ABS=260800000000003
";

    const USB_KEYBOARD: &str = "I: Bus=0003 Vendor=331a Product=5030 Version=0110
N: Name=\"Telink Zircon 660 Keyboard\"
B: PROP=0
B: EV=120013
B: KEY=1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe
";

    fn form(chassis: Option<u32>, devices: &str) -> (&'static str, &'static str) {
        let found = inputs(devices);
        let device = device_of(None, chassis, &found);
        (device, form_of(None, device, &found))
    }

    #[test]
    fn a_touchscreen_without_a_keyboard_is_a_tablet() {
        let found = inputs(TABLET);
        assert!(found.touch && !found.keyboard && !found.pointer);
        assert_eq!(form(Some(10), TABLET), ("tablet", "tablet"));
    }

    #[test]
    fn a_keyboard_alone_leaves_a_tablet_a_tablet() {
        assert_eq!(form(Some(10), &format!("{TABLET}\n{USB_KEYBOARD}")), ("tablet", "tablet"));
    }

    /// A keyboard of its own, not a mouse's side buttons.
    fn keyboard() -> String {
        USB_KEYBOARD.replace("Vendor=331a Product=5030", "Vendor=046d Product=c31c")
    }

    #[test]
    fn a_mouse_or_a_touchpad_alone_leaves_a_tablet_a_tablet() {
        for pointer in [MOUSE.to_string(), TOUCHPAD.to_string(), format!("{MOUSE}\n{USB_KEYBOARD}")] {
            assert!(inputs(&pointer).pointer);
            assert_eq!(form(Some(10), &format!("{TABLET}\n{pointer}")), ("tablet", "tablet"));
        }
    }

    #[test]
    fn a_mouse_and_a_keyboard_make_a_tablet_a_laptop_still_a_tablet_device() {
        for pointer in [MOUSE, TOUCHPAD] {
            let both = format!("{TABLET}\n{pointer}\n{}", keyboard());
            assert_eq!(form(Some(10), &both), ("tablet", "laptop"));
        }
    }

    #[test]
    fn a_keyboard_and_mouse_on_one_receiver_are_both() {
        let at = |t: &str, part: u32| t.replace("\nB: PROP", &format!("\nP: Phys=usb-0000:00:14.0-1/input{part}\nB: PROP"));
        let set = format!("{TABLET}\n{}\n{}", at(USB_KEYBOARD, 0), at(MOUSE, 1));
        assert_eq!(form(Some(10), &set), ("tablet", "laptop"));
        // Two of one make, each in its own socket.
        let apart = set.replace("14.0-1/input1", "14.0-2/input0");
        assert_eq!(form(Some(10), &apart), ("tablet", "laptop"));
        // A mouse with keys on its side.
        let gaming = format!("{TABLET}\n{}\n{}", at(MOUSE, 0), at(USB_KEYBOARD, 1));
        assert_eq!(form(Some(10), &gaming), ("tablet", "tablet"));
    }

    #[test]
    fn a_controller_leaves_a_tablet_a_tablet() {
        for pad in [DUALSHOCK, XBOX] {
            assert_eq!(form(Some(10), &format!("{TABLET}\n{pad}")), ("tablet", "tablet"));
        }
        // The touchpad listed before its controller's buttons too.
        let mut parts: Vec<&str> = DUALSHOCK.split("\n\n").collect();
        parts.reverse();
        assert_eq!(form(Some(10), &format!("{TABLET}\n{}", parts.join("\n\n"))), ("tablet", "tablet"));
    }

    #[test]
    fn a_controller_that_is_a_mouse_and_a_keyboard_as_well_is_neither() {
        let steam = |t: &str| {
            t.replace("Vendor=331a Product=5030", "Vendor=28de Product=1142")
                .replace("Vendor=045e Product=028e", "Vendor=28de Product=1142")
        };
        let all = format!("{TABLET}\n{}\n{}\n{}", steam(MOUSE), steam(USB_KEYBOARD), steam(XBOX));
        assert_eq!(form(Some(10), &all), ("tablet", "tablet"));
        assert!(!inputs(&all).plugged_keyboard);
    }

    #[test]
    fn a_controller_counts_for_neither_beside_a_mouse_or_a_keyboard() {
        for pad in [DUALSHOCK, XBOX] {
            let with = |rest: &str| form(Some(10), &format!("{TABLET}\n{pad}\n{rest}"));
            assert_eq!(with(MOUSE), ("tablet", "tablet"));
            assert_eq!(with(&keyboard()), ("tablet", "tablet"));
            assert_eq!(with(&format!("{MOUSE}\n{}", keyboard())), ("tablet", "laptop"));
        }
    }

    #[test]
    fn a_laptop_with_its_own_keyboard_is_a_computer() {
        let found = inputs(&format!("{TABLET}\n{KEYBOARD}"));
        assert!(found.built_in_keyboard);
        assert_eq!(form(Some(10), &format!("{TABLET}\n{KEYBOARD}")), ("computer", "laptop"));
        assert_eq!(device_of(Some("tablet"), Some(10), &found), "tablet");
        assert_eq!(form_of(Some("tablet"), "tablet", &inputs(MOUSE)), "tablet");
        assert!(!found.plugged_keyboard);
    }

    #[test]
    fn a_keyboard_plugged_in_is_one() {
        assert!(inputs(&format!("{TABLET}\n{USB_KEYBOARD}")).plugged_keyboard);
    }

    #[test]
    fn a_mouse_receivers_keys_are_not_a_keyboard() {
        let found = inputs(&format!("{TABLET}\n{MOUSE}\n{USB_KEYBOARD}"));
        assert!(found.keyboard && !found.plugged_keyboard);
        let other = USB_KEYBOARD.replace("Vendor=331a", "Vendor=046d");
        assert!(inputs(&format!("{TABLET}\n{MOUSE}\n{other}")).plugged_keyboard);
    }
}

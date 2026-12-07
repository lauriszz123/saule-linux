//! What the machine is used as: a tablet or a computer with a keyboard.
//!
//! The window manager lays itself out for it (a tablet's apps fill the
//! screen and are touched, not pointed at), from the file `form`:
//!
//!   form      tablet | laptop
//!   touch     yes | no       a touchscreen is there
//!   keyboard  yes | no       a keyboard with letters is there
//!
//! A tablet is what the firmware says is one (DMI chassis type 30, a
//! tablet, or 32, a detachable with its keyboard off), or a machine with a
//! touchscreen and no keyboard. A keyboard plugged in, by USB or Bluetooth,
//! makes a tablet a laptop until it is taken out again: the devices are
//! looked at again every few seconds. `SAULE_FORM=tablet` (or `laptop`), in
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
    let (touch, keyboard) = inputs(&devices);
    let chassis = fs::read_to_string(CHASSIS)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok());
    let asked = std::env::var("SAULE_FORM").ok();
    let form = form_of(asked.as_deref(), chassis, touch, keyboard);
    let yes = |b: bool| if b { "yes" } else { "no" };
    files::say(
        "form",
        &[
            format!("form {form}"),
            format!("touch {}", yes(touch)),
            format!("keyboard {}", yes(keyboard)),
        ],
    );
}

/// Tablet or laptop, from what is asked, the chassis and the inputs.
fn form_of(asked: Option<&str>, chassis: Option<u32>, touch: bool, keyboard: bool) -> &'static str {
    match asked {
        Some("tablet") => return "tablet",
        Some("laptop") => return "laptop",
        _ => {}
    }
    let tablet_body = matches!(chassis, Some(30) | Some(32));
    if (tablet_body || touch) && !keyboard {
        "tablet"
    } else {
        "laptop"
    }
}

/// Whether `/proc/bus/input/devices` lists a touchscreen (a device that
/// reports where on the screen it is touched: INPUT_PROP_DIRECT with
/// absolute positions), and a keyboard (keys A, Z and the space bar).
fn inputs(devices: &str) -> (bool, bool) {
    let mut touch = false;
    let mut keyboard = false;
    for device in devices.split("\n\n") {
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
        let (prop, abs, key) = (bits("PROP"), bits("ABS"), bits("KEY"));
        if has(&prop, PROP_DIRECT) && (has(&abs, ABS_MT_POSITION_X) || has(&abs, ABS_X)) {
            touch = true;
        }
        if has(&key, KEY_A) && has(&key, KEY_Z) && has(&key, KEY_SPACE) {
            keyboard = true;
        }
    }
    (touch, keyboard)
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

    #[test]
    fn a_touchscreen_without_a_keyboard_is_a_tablet() {
        assert_eq!(inputs(TABLET), (true, false));
        assert_eq!(form_of(None, Some(10), true, false), "tablet");
    }

    #[test]
    fn a_keyboard_makes_it_a_laptop_and_asking_wins() {
        let both = format!("{TABLET}\n{KEYBOARD}");
        assert_eq!(inputs(&both), (true, true));
        assert_eq!(form_of(None, Some(30), true, true), "laptop");
        assert_eq!(form_of(None, Some(30), false, false), "tablet");
        assert_eq!(form_of(Some("tablet"), Some(10), false, true), "tablet");
        assert_eq!(form_of(None, Some(10), false, true), "laptop");
    }
}

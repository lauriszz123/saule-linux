//! Sleep: when asked, and when the lid closes; and the processor's speed.
//!
//! Suspending to memory is writing `mem` to `/sys/power/state`; the write
//! returns when the machine has woken again. The lid is a switch among the
//! kernel's input devices (the ACPI button driver's "Lid Switch").
//!
//! How it stands, in `power`:
//!
//!   sleeps N       how many times it has been put to sleep. The window
//!                  manager locks the screen when this goes up, so what
//!                  wakes is a locked screen
//!   lid open|closed|none
//!   lid-action sleep|lock|nothing   what closing the lid does: sleep;
//!                  only lock the screen (the window manager does, seeing
//!                  `lid closed`); or nothing
//!   saving on|off|none   whether the processor is held to its slowest
//!                  speed, to last longer on a battery; `none` where its
//!                  speed can't be set
//!
//! How the processor's speed is chosen follows the power: flat out while
//! the computer is plugged in (or has no battery), so a frame never waits
//! for the processor to speed up; chosen by load (`schedutil`) on the
//! battery or when saving. See `watch_supply`.
//!
//! The requests (`power …`): `lid sleep|lock|nothing`, `saving on|off`.

use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::time::Duration;

use crate::files;

const STATE: &str = "/sys/power/state";

/// How long the session has to see `sleeps` go up and draw its lock
/// screen before the machine stops.
const NOTICE: Duration = Duration::from_millis(700);

struct Power {
    sleeps: u64,
    lid: &'static str,
    lid_action: &'static str,
    saving: &'static str,
}

static POWER: Mutex<Power> = Mutex::new(Power {
    sleeps: 0,
    lid: "none",
    lid_action: "sleep",
    saving: "none",
});

fn say(power: &Power) {
    files::say(
        "power",
        &[
            format!("sleeps {}", power.sleeps),
            format!("lid {}", power.lid),
            format!("lid-action {}", power.lid_action),
            format!("saving {}", power.saving),
        ],
    );
}

/// The processors' speed limits, where the kernel lets them be set: each
/// one's `cpufreq` folder.
const CPUS: &str = "/sys/devices/system/cpu";

fn speed_folders() -> Vec<std::path::PathBuf> {
    let Ok(entries) = fs::read_dir(CPUS) else {
        return Vec::new();
    };
    let mut folders: Vec<_> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("cpu")
                && name[3..].chars().all(|c| c.is_ascii_digit())
                && name.len() > 3
        })
        .map(|entry| entry.path().join("cpufreq"))
        .filter(|folder| folder.join("scaling_max_freq").exists())
        .collect();
    folders.sort();
    folders
}

/// Hold every processor to its slowest speed (`on`), or let it go as fast
/// as it can again. False where no speed can be set.
fn hold_speed(on: bool) -> bool {
    let folders = speed_folders();
    let mut done = false;
    for folder in &folders {
        let limit = if on {
            "cpuinfo_min_freq"
        } else {
            "cpuinfo_max_freq"
        };
        let Ok(speed) = fs::read_to_string(folder.join(limit)) else {
            continue;
        };
        if fs::write(folder.join("scaling_max_freq"), speed.trim()).is_ok() {
            done = true;
        }
    }
    done
}

/// How often the power supply is looked at, for the speed policy.
const SUPPLY_EVERY: Duration = Duration::from_secs(4);

const SUPPLIES: &str = "/sys/class/power_supply";

/// Whether the computer runs from the wall: an adapter that is online, or
/// no battery at all (a desktop, a virtual machine).
fn plugged_in() -> bool {
    plugged_in_at(std::path::Path::new(SUPPLIES))
}

fn plugged_in_at(supplies: &std::path::Path) -> bool {
    let Ok(entries) = fs::read_dir(supplies) else {
        return true;
    };
    let (mut battery, mut mains) = (false, false);
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = fs::read_to_string(path.join("type")).unwrap_or_default();
        match kind.trim() {
            "Battery" => battery = true,
            "Mains" | "USB" => {
                let online = fs::read_to_string(path.join("online")).unwrap_or_default();
                mains |= online.trim() == "1";
            }
            _ => {}
        }
    }
    mains || !battery
}

/// The policy each processor's speed should follow.
fn governor_for(plugged: bool, saving: bool) -> &'static str {
    if plugged && !saving {
        "performance"
    } else {
        "schedutil"
    }
}

/// Set every processor's policy to `wanted`, where the kernel offers it
/// and it is not that already.
fn set_governor(wanted: &str) {
    for folder in speed_folders() {
        let offered =
            fs::read_to_string(folder.join("scaling_available_governors")).unwrap_or_default();
        if !offered.split_whitespace().any(|name| name == wanted) {
            continue;
        }
        let now = fs::read_to_string(folder.join("scaling_governor")).unwrap_or_default();
        if now.trim() != wanted {
            let _ = fs::write(folder.join("scaling_governor"), wanted);
        }
    }
}

/// Keep the speed policy in step with the power supply, in a thread.
pub fn watch_supply() {
    if speed_folders().is_empty() {
        return;
    }
    std::thread::spawn(|| loop {
        let saving = POWER
            .lock()
            .map(|power| power.saving == "on")
            .unwrap_or(false);
        set_governor(governor_for(plugged_in(), saving));
        std::thread::sleep(SUPPLY_EVERY);
    });
}

/// Look at what can be set, and say how it stands: at the start.
pub fn start() {
    if let Ok(mut power) = POWER.lock() {
        if !speed_folders().is_empty() {
            power.saving = "off";
        }
        say(&power);
    }
}

/// `power lid sleep|lock|nothing` and `power saving on|off`.
pub fn ask(rest: &str) {
    let (word, value) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let Ok(mut power) = POWER.lock() else {
        return;
    };
    match (word, value.trim()) {
        ("lid", "sleep") => power.lid_action = "sleep",
        ("lid", "lock") => power.lid_action = "lock",
        ("lid", "nothing") => power.lid_action = "nothing",
        ("saving", on @ ("on" | "off")) => {
            if power.saving != "none" && hold_speed(on == "on") {
                power.saving = if on == "on" { "on" } else { "off" };
                set_governor(governor_for(plugged_in(), on == "on"));
            }
        }
        _ => {
            eprintln!("saule-system: unknown power request `{rest}`");
            return;
        }
    }
    say(&power);
}

/// Put the machine to sleep, and come back when it has woken. One at a
/// time: asked again while it is going down, the second is the first.
pub fn sleep() {
    let Ok(mut power) = POWER.try_lock() else {
        return;
    };
    power.sleeps += 1;
    say(&power);
    std::thread::sleep(NOTICE);

    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    if let Err(error) = fs::write(STATE, "mem") {
        eprintln!("saule-system: could not sleep: {error}");
    }
}

/// Watch the lid, in a thread: closing it is asking for sleep.
pub fn watch_lid() {
    if let Ok(power) = POWER.lock() {
        say(&power);
    }
    std::thread::spawn(|| {
        // The lid's device is there from the start; a moment is allowed
        // for it all the same.
        let lid = (0..10).find_map(|attempt| {
            if attempt > 0 {
                std::thread::sleep(Duration::from_secs(1));
            }
            lid_switch()
        });
        let Some(mut lid) = lid else {
            return;
        };
        set_lid("open");

        // One `struct input_event` on 64-bit Linux: a `timeval`, then
        // type, code and value.
        let mut event = [0u8; 24];
        while lid.read_exact(&mut event).is_ok() {
            let kind = u16::from_ne_bytes([event[16], event[17]]);
            let code = u16::from_ne_bytes([event[18], event[19]]);
            let value = i32::from_ne_bytes([event[20], event[21], event[22], event[23]]);
            if kind == EV_SW && code == SW_LID {
                if value != 0 {
                    set_lid("closed");
                    let sleeps = POWER.lock().map(|power| power.lid_action == "sleep");
                    if sleeps.unwrap_or(true) {
                        sleep();
                    }
                } else {
                    set_lid("open");
                }
            }
        }
    });
}

fn set_lid(lid: &'static str) {
    if let Ok(mut power) = POWER.lock() {
        power.lid = lid;
        say(&power);
    }
}

const EV_SW: u16 = 0x05;
const SW_LID: u16 = 0x00;

/// `EVIOCGBIT(ev, len)`: which codes of event type `ev` a device has.
fn eviocgbit(ev: u16, len: usize) -> libc::Ioctl {
    ((2u64 << 30) | ((len as u64) << 16) | (0x45 << 8) | (0x20 + u64::from(ev))) as libc::Ioctl
}

/// The input device that has a lid switch, opened to read.
fn lid_switch() -> Option<File> {
    let entries = fs::read_dir("/dev/input").ok()?;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("event") {
            continue;
        }
        let Ok(file) = File::open(entry.path()) else {
            continue;
        };
        let mut switches = [0u8; 8];
        // SAFETY: the request writes at most the length encoded in it into
        // the array passed, which is that long.
        let got = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                eviocgbit(EV_SW, switches.len()),
                switches.as_mut_ptr(),
            )
        };
        if got >= 0 && switches[0] & (1 << SW_LID) != 0 {
            return Some(file);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supplies(name: &str, each: &[(&str, &str, &str)]) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("supplies-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (supply, kind, online) in each {
            let folder = root.join(supply);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("type"), format!("{kind}\n")).unwrap();
            if !online.is_empty() {
                fs::write(folder.join("online"), format!("{online}\n")).unwrap();
            }
        }
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn plugged_in_is_an_online_adapter_or_no_battery_at_all() {
        let on_battery = supplies("battery", &[("BAT0", "Battery", ""), ("AC", "Mains", "0")]);
        assert!(!plugged_in_at(&on_battery));
        let charging = supplies("charging", &[("BAT0", "Battery", ""), ("AC", "Mains", "1")]);
        assert!(plugged_in_at(&charging));
        let desktop = supplies("desktop", &[]);
        assert!(plugged_in_at(&desktop));
    }

    #[test]
    fn flat_out_only_when_plugged_in_and_not_saving() {
        assert_eq!(governor_for(true, false), "performance");
        assert_eq!(governor_for(true, true), "schedutil");
        assert_eq!(governor_for(false, false), "schedutil");
    }
}

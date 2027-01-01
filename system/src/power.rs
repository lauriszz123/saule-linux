//! The lid, and the processor's speed; and how sleep went (`sleep.rs`).
//!
//! The lid is a switch among the kernel's input devices (the ACPI button
//! driver's "Lid Switch"): closed, the machine is put to sleep.
//!
//! How it stands, in `power`, after what `sleep.rs` says there:
//!
//!   lid open|closed|none
//!   lid-action sleep|lock|nothing   what closing the lid does: sleep;
//!                  only lock the screen (the window manager does, seeing
//!                  `lid closed`); or nothing
//!   saving on|off|none   whether the processor is held to its base
//!                  speed (no turbo), to last longer on a battery; `none`
//!                  where its speed can't be set
//!   locked on|off  whether the screen is locked (the window manager says)
//!
//! The processor's speed is chosen by its load (`schedutil`), up to a
//! limit that saves power as far as what it is used for allows (`limit`):
//!
//!   locked              its slowest: nothing is being done on it
//!   Low Power Mode      its base speed, no turbo
//!   otherwise           all it has, as the load asks
//!
//! While a finger is on the screen, and as the screen wakes, the window
//! manager says so (`power busy`, every half second or so): the processor
//! is then kept at its base speed at least, locked or not (`boost`), for
//! `BOOST_HOLD` after the last, so that a swipe (the lock screen's too)
//! does not start at the slowest speed and wait for the load to raise it,
//! as an iPad's and a phone's do.
//!
//! The requests (`power …`): `lid sleep|lock|nothing`, `saving on|off`,
//! `locked on|off`, `busy`, and `outside on|off`: another screen is in use
//! as a desktop. Then, on the charger, closing the lid is not asking for
//! sleep: the machine is used on that screen, as a Mac's is.

use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::files;
use crate::sleep::{self, Told};

struct Power {
    told: Told,
    outside: bool,
    lid: &'static str,
    lid_action: &'static str,
    saving: &'static str,
    locked: bool,
}

static POWER: Mutex<Power> = Mutex::new(Power {
    told: Told::NONE,
    outside: false,
    lid: "none",
    lid_action: "sleep",
    saving: "none",
    locked: false,
});

fn say(power: &Power) {
    let mut lines = power.told.lines();
    lines.extend([
        format!("lid {}", power.lid),
        format!("lid-action {}", power.lid_action),
        format!("saving {}", power.saving),
        format!("locked {}", if power.locked { "on" } else { "off" }),
    ]);
    files::say("power", &lines);
}

/// Change what is told of sleep.
pub fn tell(change: impl FnOnce(&mut Told)) {
    if let Ok(mut power) = POWER.lock() {
        change(&mut power.told);
        say(&power);
    }
}

/// How full the machine's own battery is, where it has one.
pub fn charge() -> Option<u32> {
    crate::watch::battery(Path::new(SUPPLIES)).get("capacity")?.parse().ok()
}

/// Whether the machine runs on its charger, or has no battery.
fn plugged_in(supplies: &Path) -> bool {
    let battery = crate::watch::battery(supplies);
    battery.get("status").is_none_or(|status| status != "Discharging")
}

/// Whether closing the lid is asking for sleep, as things are now.
pub fn lid_sleeps() -> bool {
    POWER.lock().is_ok_and(|power| sleeps_closed(power.lid_action, power.outside, plugged_in(Path::new(SUPPLIES))))
}

fn sleeps_closed(action: &str, outside: bool, plugged_in: bool) -> bool {
    action == "sleep" && !(outside && plugged_in)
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

fn read_khz(path: &std::path::Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// A processor's base speed, in kHz: what it runs at without turbo, and
/// what saving holds it to. Where the kernel says (`base_frequency`);
/// else nearly three quarters of the most it reaches, as the Atoms and
/// Celerons this runs on have it (Z3735G: 1.33 of 1.83 GHz); never under
/// the least.
fn base_speed(folder: &std::path::Path) -> Option<u64> {
    let least = read_khz(&folder.join("cpuinfo_min_freq"))?;
    let most = read_khz(&folder.join("cpuinfo_max_freq"))?;
    let base = read_khz(&folder.join("base_frequency")).unwrap_or(most * 73 / 100);
    Some(base.clamp(least, most))
}

/// The most and the least a processor that runs from `least` to `most`
/// kHz, with its base speed `base`, is let run at (kHz): see the module's
/// account. Boosted (`busy`), at its base speed at least, locked or not.
///
/// Low Power Mode holds it to its base speed, not its slowest: held at
/// 500 MHz (the Z3735G's least) the tablet was a third as fast as it can
/// be, every frame of every animation late; base speed leaves out only
/// the turbo, which is where the power goes. Locked, nothing is drawn but
/// the lock screen, and a finger on it boosts it.
fn limit(least: u64, base: u64, most: u64, saving: bool, locked: bool, boosted: bool) -> (u64, u64) {
    let cap = if boosted {
        if saving || locked { base } else { most }
    } else if locked {
        least
    } else if saving {
        base
    } else {
        most
    };
    let floor = if boosted { base.min(cap) } else { least };
    (cap, floor)
}

/// Whether a finger has the processor kept up just now (`boost`).
static BOOSTED: AtomicBool = AtomicBool::new(false);

/// Every processor's limits set as `power` and a finger have them
/// (`limit`). False where no speed can be set.
fn apply_speed(power: &Power) -> bool {
    let boosted = BOOSTED.load(Ordering::Relaxed);
    let saving = power.saving == "on";
    let mut done = false;
    for folder in speed_folders() {
        let (Some(least), Some(most), Some(base)) = (
            read_khz(&folder.join("cpuinfo_min_freq")),
            read_khz(&folder.join("cpuinfo_max_freq")),
            base_speed(&folder),
        ) else {
            continue;
        };
        let (cap, floor) = limit(least, base, most, saving, power.locked, boosted);
        // The floor down first, so that no cap is ever under it, then the
        // cap, then the floor up to where it goes.
        let _ = fs::write(folder.join("scaling_min_freq"), least.to_string());
        if fs::write(folder.join("scaling_max_freq"), cap.to_string()).is_ok() {
            done = true;
        }
        if floor != least {
            let _ = fs::write(folder.join("scaling_min_freq"), floor.to_string());
        }
    }
    done
}

/// The limits set again as the power now stands.
fn reapply() {
    if let Ok(power) = POWER.lock() {
        if power.saving != "none" {
            apply_speed(&power);
        }
    }
}

/// How long the processor is kept at base speed at least after the last
/// `power busy`: the swipe's motion going on after the finger lifts.
const BOOST_HOLD: Duration = Duration::from_millis(1200);

/// Until when it is kept up, and whether a thread is keeping it.
static BOOST: Mutex<Option<std::time::Instant>> = Mutex::new(None);

/// A finger on the screen, or the screen waking: the processor kept at
/// its base speed at least for `BOOST_HOLD` (`limit`), then let down
/// again. `BOOST` is never held while `POWER` is taken, nor the other
/// way round.
fn boost() {
    let until = std::time::Instant::now() + BOOST_HOLD;
    let Ok(mut boost) = BOOST.lock() else {
        return;
    };
    let running = boost.is_some();
    *boost = Some(until);
    drop(boost);
    if running {
        return;
    }
    BOOSTED.store(true, Ordering::Relaxed);
    reapply();
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_millis(200));
        let Ok(mut boost) = BOOST.lock() else {
            return;
        };
        if boost.is_some_and(|until| std::time::Instant::now() < until) {
            continue;
        }
        *boost = None;
        drop(boost);
        BOOSTED.store(false, Ordering::Relaxed);
        reapply();
        return;
    });
}

/// How often the power supply is looked at, for the speed policy.
const SUPPLY_EVERY: Duration = Duration::from_secs(4);

const SUPPLIES: &str = "/sys/class/power_supply";

/// The policy each processor's speed follows: by its load, up to the
/// limit (`limit`). Plugged in it was flat out (`performance`): power
/// spent, and heat, for nothing most of the time; a finger on the screen
/// raises it at once all the same (`boost`).
const GOVERNOR: &str = "schedutil";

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

/// Keep the speed policy set (the kernel's own may be put back by a
/// processor coming back online), and a charger's input open wide enough
/// to charge, in a thread.
pub fn watch_supply() {
    let speeds = !speed_folders().is_empty();
    std::thread::spawn(move || loop {
        if speeds {
            set_governor(GOVERNOR);
        }
        widen_chargers(std::path::Path::new(SUPPLIES));
        crate::pace::rest(SUPPLY_EVERY);
    });
}

/// What a USB charger's input is opened to: what a wall charger is given
/// (axp288_charger's own figure for one), and the Iconia's own charger.
const CHARGER_INPUT: u64 = 2_000_000;

/// A USB charger online but held to less than `CHARGER_INPUT` (µA) opened
/// to it. The X-Powers AXP288 (Bay Trail tablets) is told the charger's
/// kind by a detection that on some boards never finishes or says a
/// computer's port: held at 0.5 A, less than the tablet uses with its
/// screen on, it does not charge while it runs (and does when off,
/// where the chip decides alone). The chip holds its input voltage up
/// (4.4 V) by drawing less, so a port that gives less is not overdrawn.
fn widen_chargers(supplies: &std::path::Path) -> usize {
    let Ok(entries) = fs::read_dir(supplies) else {
        return 0;
    };
    let mut widened = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let read = |name: &str| fs::read_to_string(path.join(name)).unwrap_or_default();
        if read("type").trim() != "USB" || read("online").trim() != "1" {
            continue;
        }
        let Ok(limit) = read("input_current_limit").trim().parse::<u64>() else {
            continue;
        };
        if limit < CHARGER_INPUT
            && fs::write(path.join("input_current_limit"), CHARGER_INPUT.to_string()).is_ok()
        {
            eprintln!(
                "power: {} let in {} mA, now {} mA",
                entry.file_name().to_string_lossy(),
                limit / 1000,
                CHARGER_INPUT / 1000
            );
            widened += 1;
        }
    }
    widened
}

/// Look at what can be set, and say how it stands: at the start.
pub fn start() {
    if let Ok(mut power) = POWER.lock() {
        if !speed_folders().is_empty() {
            power.saving = "off";
            set_governor(GOVERNOR);
            apply_speed(&power);
        }
        say(&power);
    }
}

/// `power lid sleep|lock|nothing`, `power saving on|off`, `power locked
/// on|off` and `power busy`.
pub fn ask(rest: &str) {
    let (word, value) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    let Ok(mut power) = POWER.lock() else {
        return;
    };
    match (word, value.trim()) {
        ("lid", "sleep") => power.lid_action = "sleep",
        ("lid", "lock") => power.lid_action = "lock",
        ("lid", "nothing") => power.lid_action = "nothing",
        ("outside", on @ ("on" | "off")) => power.outside = on == "on",
        ("busy", "") => {
            drop(power);
            boost();
            return;
        }
        ("saving", on @ ("on" | "off")) => {
            if power.saving != "none" {
                power.saving = if on == "on" { "on" } else { "off" };
                apply_speed(&power);
            }
        }
        ("locked", on @ ("on" | "off")) => {
            power.locked = on == "on";
            if power.saving != "none" {
                apply_speed(&power);
            }
        }
        _ => {
            eprintln!("saule-system: unknown power request `{rest}`");
            return;
        }
    }
    say(&power);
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
        // It may have been started closed.
        set_lid(if closed(&lid) == Some(true) { "closed" } else { "open" });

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
                    if lid_sleeps() {
                        sleep::lid(true);
                    }
                } else {
                    set_lid("open");
                    sleep::lid(false);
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

/// Whether the lid is closed now, by its switch itself; `None` for a
/// machine without one.
pub fn lid_closed() -> Option<bool> {
    closed(&lid_switch()?)
}

fn closed(lid: &File) -> Option<bool> {
    // `EVIOCGSW(len)`: which of the device's switches are on.
    const EVIOCGSW: libc::Ioctl = ((2u64 << 30) | (8 << 16) | (0x45 << 8) | 0x1b) as libc::Ioctl;
    let mut on = [0u8; 8];
    // SAFETY: the request writes at most the length encoded in it into
    // the array passed, which is that long.
    let got = unsafe { libc::ioctl(lid.as_raw_fd(), EVIOCGSW, on.as_mut_ptr()) };
    (got >= 0).then_some(on[0] & (1 << SW_LID) != 0)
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
    #[test]
    fn a_usb_charger_held_low_is_opened_up() {
        let dir = std::env::temp_dir().join(format!("saule-chargers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let low = dir.join("axp288_charger");
        let off = dir.join("other_charger");
        let battery = dir.join("battery");
        for (folder, kind, online, limit) in [
            (&low, "USB", "1", "500000"),
            (&off, "USB", "0", "500000"),
            (&battery, "Battery", "1", "500000"),
        ] {
            fs::create_dir_all(folder).unwrap();
            fs::write(folder.join("type"), format!("{kind}\n")).unwrap();
            fs::write(folder.join("online"), format!("{online}\n")).unwrap();
            fs::write(folder.join("input_current_limit"), format!("{limit}\n")).unwrap();
        }
        assert_eq!(super::widen_chargers(&dir), 1);
        let now = fs::read_to_string(low.join("input_current_limit")).unwrap();
        assert_eq!(now.trim(), "2000000");
        let left = fs::read_to_string(off.join("input_current_limit")).unwrap();
        assert_eq!(left.trim(), "500000");
        // Opened, it is left alone.
        assert_eq!(super::widen_chargers(&dir), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn a_closed_lid_is_sleep_unless_another_screen_is_used_on_the_charger() {
        assert!(sleeps_closed("sleep", false, true));
        assert!(!sleeps_closed("sleep", true, true));
        assert!(sleeps_closed("sleep", true, false));
        assert!(!sleeps_closed("lock", false, false));
        assert!(!sleeps_closed("nothing", false, false));
    }

    #[test]
    fn saving_holds_to_the_base_speed_not_the_slowest() {
        let dir = std::env::temp_dir().join(format!("saule-speed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cpuinfo_min_freq"), "499800\n").unwrap();
        fs::write(dir.join("cpuinfo_max_freq"), "1832600\n").unwrap();
        // The Z3735G: no base_frequency file, 1.33 of 1.83 GHz.
        assert_eq!(base_speed(&dir), Some(1_337_798));
        fs::write(dir.join("base_frequency"), "1333000\n").unwrap();
        assert_eq!(base_speed(&dir), Some(1_333_000));
        fs::write(dir.join("base_frequency"), "100\n").unwrap();
        assert_eq!(base_speed(&dir), Some(499_800));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locked_is_slowest_saving_is_base_and_otherwise_all_of_it() {
        // The Z3735G: 0.5, 1.33 and 1.83 GHz.
        let (least, base, most) = (499_800, 1_333_000, 1_832_600);
        let limits = |saving, locked, boosted| limit(least, base, most, saving, locked, boosted);
        assert_eq!(limits(false, false, false), (most, least));
        assert_eq!(limits(true, false, false), (base, least));
        assert_eq!(limits(false, true, false), (least, least));
        assert_eq!(limits(true, true, false), (least, least));
        // A finger: base speed at least, and no more than saving allows.
        assert_eq!(limits(false, false, true), (most, base));
        assert_eq!(limits(true, false, true), (base, base));
        assert_eq!(limits(false, true, true), (base, base));
    }
}

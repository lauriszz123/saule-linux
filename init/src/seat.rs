//! Who may use the screen and the input devices.
//!
//! The kernel creates every device node in `/dev` as `root`, mode 0600. The
//! display server doesn't run as root, so init hands these to a group,
//! mode 0660:
//!
//!   /dev/dri/card*, /dev/fb*      → `video`  (drawing on the screen)
//!   /dev/dri/renderD*             → `render` (drawing with the graphics
//!                                   chip, to nowhere anybody sees)
//!   /dev/input/event*, mice, …    → `input`  (keyboard, mouse, touchpad)
//!   a game controller's event*, js* → `gamepad` (read by games)
//!   a game controller's hidraw*     → `gamepad` (its own reports, which
//!                                   SDL's drivers for PlayStation's,
//!                                   Nintendo's and Valve's read, as on
//!                                   any Linux with Steam's device rules;
//!                                   a keyboard's stays root's alone)
//!   /dev/uinput                   → everyone's (a game controller drawn on
//!                                   the touchscreen, made by the window
//!                                   manager; Steam's. Whoever opens it can
//!                                   type as a keyboard, so an app is asked
//!                                   about first: see `gate.rs`)
//!   /dev/snd/*                    → `audio`  (playing sound; what records
//!                                   is asked about first)
//!   /dev/video*, media*, v4l*     → everyone's, asked about first
//!
//! and the accounts in those groups can open them: the session's,
//! `display`, in all of them, and the person's, whose apps draw and play,
//! in `render`, `audio` and `gamepad`. Devices that
//! appear later — a USB mouse plugged in — are fixed as the kernel announces
//! them (a uevent), by a thread that does nothing else.

use std::path::Path;

use crate::account::{self, group_id};
use crate::log;

struct Rule {
    /// A path under `/dev` starting with this…
    prefix: &'static str,
    /// …belongs to this group.
    group: &'static str,
}

const RULES: &[Rule] = &[
    // Before the rest of `dri/`: the first rule that fits is the one.
    Rule {
        prefix: "dri/renderD",
        group: "render",
    },
    Rule {
        prefix: "dri/",
        group: "video",
    },
    Rule {
        prefix: "fb",
        group: "video",
    },
    // Joysticks as the old interface has them, which some games read.
    Rule {
        prefix: "input/js",
        group: "gamepad",
    },
    Rule {
        prefix: "input/",
        group: "input",
    },
    Rule {
        prefix: "snd/",
        group: "audio",
    },
    Rule {
        prefix: "uinput",
        group: "display",
    },
    Rule {
        prefix: "video",
        group: "camera",
    },
    Rule {
        prefix: "media",
        group: "camera",
    },
    Rule {
        prefix: "v4l",
        group: "camera",
    },
    // Only a controller's: see `fix`.
    Rule {
        prefix: "hidraw",
        group: "gamepad",
    },
];

/// Fix every device there is now, and keep fixing the ones that come later.
pub fn start() {
    fix_all(Path::new("/dev"), "");

    if let Err(error) = std::thread::Builder::new().name("seat".into()).spawn(watch) {
        log::warn(&format!(
            "devices plugged in later won't be usable: {error}"
        ));
    }
}

/// Walk `/dev` (only the directories a rule can match) and fix what matches.
fn fix_all(dir: &Path, relative: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = format!("{relative}{name}");
        let Ok(kind) = entry.file_type() else {
            continue;
        };

        if kind.is_dir() {
            let as_dir = format!("{relative}/");
            if RULES
                .iter()
                .any(|rule| rule.prefix.starts_with(&as_dir) || as_dir.starts_with(rule.prefix))
            {
                fix_all(&entry.path(), &as_dir);
            }
        } else if !kind.is_symlink() {
            fix(&relative);
        }
    }
}

/// Devices anyone may open, as on any Linux: FUSE, through which a
/// Flatpak app's document portal mounts the files it is given (Dolphin's
/// said "failed to open /dev/fuse: Permission denied").
const OPEN_TO_ALL: &[&str] = &["fuse"];

/// Give `/dev/<relative>` to its group, if a rule names one.
fn fix(relative: &str) {
    if OPEN_TO_ALL.contains(&relative) {
        let path = Path::new("/dev").join(relative);
        if let Err(error) = account::chmod(&path, 0o666) {
            log::warn(&format!("could not open {} to all: {error}", path.display()));
        }
        return;
    }
    let Some(rule) = RULES.iter().find(|rule| relative.starts_with(rule.prefix)) else {
        return;
    };
    // A HID device's own reports: a game controller's are the games', and
    // nothing else's is anyone's but root's (a keyboard's are what is
    // typed).
    if relative.starts_with("hidraw") && !hid_controller(Path::new("/sys"), relative) {
        return;
    }
    // A game controller is the games' to read; a keyboard, a mouse or a
    // screen only the display server's, so no app reads what is typed.
    // A pointer that gives places (a VM's tablet) has a joystick too.
    let group = match relative.strip_prefix("input/") {
        Some(event) if event.starts_with("event") && is_controller(event) => "gamepad",
        Some(js) if js.starts_with("js") && !is_controller(js) => "input",
        _ => rule.group,
    };
    let Some(gid) = group_id(group) else {
        return;
    };

    let path = Path::new("/dev").join(relative);
    // What an app is asked about: held before it is anyone's to open, and
    // root's alone where it cannot be.
    let mode = match crate::gate::what(relative) {
        None => 0o660,
        Some(_) if !crate::gate::hold(&path) => return,
        Some("microphone") => 0o660,
        Some(_) => 0o666,
    };
    if let Err(error) = account::chown(&path, 0, gid).and_then(|_| account::chmod(&path, mode)) {
        log::warn(&format!(
            "could not hand {} to {}: {error}",
            path.display(),
            group
        ));
    }
}

/// Whether input device `event` (`event7`) is a game controller, as the
/// kernel describes it in /sys: see [`controller`].
fn is_controller(event: &str) -> bool {
    let read = |what: &str| std::fs::read_to_string(format!("/sys/class/input/{event}/device/{what}")).unwrap_or_default();
    controller(&read("capabilities/key"), &read("properties"))
}

/// Whether `hidraw` (`hidraw3`) is a game controller's: one of the input
/// devices its HID device makes is (see [`controller`]). Under `sys`.
fn hid_controller(sys: &Path, hidraw: &str) -> bool {
    let inputs = sys.join("class/hidraw").join(hidraw).join("device/input");
    let Ok(entries) = std::fs::read_dir(inputs) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let read = |what: &str| std::fs::read_to_string(entry.path().join(what)).unwrap_or_default();
        controller(&read("capabilities/key"), &read("properties"))
    })
}

/// A game controller (PlayStation's, Xbox's), by its buttons as the kernel
/// lists them (`capabilities/key`: hex words, the highest first): a
/// joystick's or a gamepad's, with no mouse button, touch or letter keys;
/// or its motion sensors (`properties`: an accelerometer).
fn controller(keys: &str, properties: &str) -> bool {
    let has = |bits: &str, bit: usize| {
        let words: Vec<u64> = bits.split_whitespace().filter_map(|w| u64::from_str_radix(w, 16).ok()).collect();
        let at = bit / 64;
        at < words.len() && (words[words.len() - 1 - at] >> (bit % 64)) & 1 == 1
    };
    const ACCELEROMETER: usize = 0x06;
    const BTN_LEFT: usize = 0x110;
    const BTN_TOUCH: usize = 0x14a;
    const KEY_A: usize = 30;
    const KEY_Z: usize = 44;
    // From a joystick's first button to just before a pen's.
    let buttons = (0x120..0x140).any(|bit| has(keys, bit));
    let points = has(keys, BTN_LEFT) || has(keys, BTN_TOUCH);
    let types = has(keys, KEY_A) && has(keys, KEY_Z);
    has(properties, ACCELEROMETER) || (buttons && !points && !types)
}

/// Listen to the kernel's device announcements, and fix each new device.
fn watch() {
    // Signals are for the main thread: its `waitpid` must be the one they
    // interrupt (see `power.rs`).
    // SAFETY: a full set, applied to this thread only.
    unsafe {
        let mut all: libc::sigset_t = std::mem::zeroed();
        libc::sigfillset(&mut all);
        libc::pthread_sigmask(libc::SIG_BLOCK, &all, std::ptr::null_mut());
    }

    let socket = match uevent_socket() {
        Ok(socket) => socket,
        Err(error) => {
            log::warn(&format!(
                "devices plugged in later won't be usable: {error}"
            ));
            return;
        }
    };

    let mut buffer = vec![0u8; 8192];
    loop {
        // SAFETY: the buffer is ours and its length is passed.
        let read = unsafe { libc::recv(socket, buffer.as_mut_ptr().cast(), buffer.len(), 0) };
        if read <= 0 {
            continue;
        }

        let message = &buffer[..read as usize];
        if let Some(modalias) = added(message, "MODALIAS") {
            crate::camera::came(&modalias);
        }
        if let Some(devname) = added(message, "DEVNAME") {
            fix(&devname);
            if let Some(event) = devname.strip_prefix("input/") {
                for hidraw in own_hidraws(Path::new("/sys"), event) {
                    fix(&hidraw);
                }
            }
            // A disk plugged in (a stick): its request order.
            if is_disk(&devname) {
                crate::standing::disk_order(Path::new("/sys/block"));
            }
        }
    }
}

/// The hidraw nodes of the HID device that input device `event` is made of.
/// The kernel makes them before its input devices, by which a controller
/// is known: announced, one was not the games' yet, and stayed root's. So
/// each is looked at again as an input device of its own comes. Under
/// `sys`.
fn own_hidraws(sys: &Path, event: &str) -> Vec<String> {
    // event7 → its input device → the HID device.
    let all = sys.join("class/input").join(event).join("device/device/hidraw");
    std::fs::read_dir(all)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Whether `devname` is a whole disk (`sdb`, `mmcblk0`), not a partition
/// or another device.
fn is_disk(devname: &str) -> bool {
    let sd = devname
        .strip_prefix("sd")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase()));
    let mmc = devname
        .strip_prefix("mmcblk")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
    sd || mmc
}

/// A netlink socket that receives the kernel's uevents.
fn uevent_socket() -> std::io::Result<libc::c_int> {
    // SAFETY: plain syscalls; `address` lives across `bind`.
    unsafe {
        let socket = libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            libc::NETLINK_KOBJECT_UEVENT,
        );
        if socket < 0 {
            return Err(std::io::Error::last_os_error());
        }

        let mut address: libc::sockaddr_nl = std::mem::zeroed();
        address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        address.nl_groups = 1; // the kernel's own announcements

        let bound = libc::bind(
            socket,
            (&address as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        );
        if bound != 0 {
            let error = std::io::Error::last_os_error();
            libc::close(socket);
            return Err(error);
        }

        Ok(socket)
    }
}

/// The `key` of an `add` uevent: `DEVNAME`, e.g. `input/event4`, or
/// `MODALIAS`, what the device says it is. A uevent is a header
/// (`add@/devices/…`) and `KEY=value` lines, all NUL-separated. The node
/// already exists when it arrives: devtmpfs makes it first.
fn added(message: &[u8], key: &str) -> Option<String> {
    let mut fields = message.split(|&b| b == 0).map(String::from_utf8_lossy);

    if !fields.next()?.starts_with("add@") {
        return None;
    }

    fields.find_map(|field| field.strip_prefix(key)?.strip_prefix('=').map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_session_and_the_person_may_open_what_is_theirs() {
        let groups = include_str!("../../rootfs/etc/group");
        let has = |group: &str, account: &str| {
            groups
                .lines()
                .filter(|line| line.split(':').next() == Some(group))
                .any(|line| line.rsplit(':').next().unwrap_or("").split(',').any(|member| member == account))
        };
        // The display server in every group a rule gives devices to: out of
        // `gamepad`, it saw no controller.
        // Its own group is its account's, with no members listed.
        for rule in RULES.iter().filter(|rule| !["display", "camera"].contains(&rule.group)) {
            assert!(has(rule.group, "display"), "display in {}", rule.group);
        }
        assert!(!has("display", "user"), "no app types as a keyboard");
        for group in ["render", "audio", "gamepad"] {
            assert!(has(group, "user"), "user in {group}");
        }
        assert!(!has("input", "user"), "no app reads what is typed");
        for account in ["user", "display"] {
            assert!(!has("camera", account), "{account} sees through no camera unasked");
        }
    }

    #[test]
    fn reads_the_device_of_an_add_event() {
        let message = b"add@/devices/platform/i8042/serio1/input/input3/event3\0ACTION=add\0DEVNAME=input/event3\0SUBSYSTEM=input\0";
        assert_eq!(added(message, "DEVNAME").as_deref(), Some("input/event3"));
        assert_eq!(added(message, "MODALIAS"), None);
        let interface = b"add@/devices/usb1/1-8/1-8:1.0\0ACTION=add\0MODALIAS=usb:v0C45p6713ic0Eisc01\0";
        assert_eq!(added(interface, "MODALIAS").as_deref(), Some("usb:v0C45p6713ic0Eisc01"));
    }

    #[test]
    fn a_whole_disk_is_told_from_its_partitions() {
        assert!(is_disk("sdb") && is_disk("sdaa") && is_disk("mmcblk0"));
        assert!(
            !is_disk("sdb1") && !is_disk("mmcblk0p1") && !is_disk("input/event3") && !is_disk("sd")
        );
    }

    #[test]
    fn ignores_other_events() {
        let message = b"remove@/devices/x/event3\0ACTION=remove\0DEVNAME=input/event3\0";
        assert_eq!(added(message, "DEVNAME"), None);
        assert_eq!(added(b"add@/devices/x\0ACTION=add\0", "DEVNAME"), None);
    }

    #[test]
    fn rules_match_by_prefix() {
        let group = |path: &str| {
            RULES
                .iter()
                .find(|r| path.starts_with(r.prefix))
                .map(|r| r.group)
        };
        assert_eq!(group("dri/card0"), Some("video"));
        assert_eq!(group("fb0"), Some("video"));
        assert_eq!(group("video0"), Some("camera"));
        assert_eq!(group("media0"), Some("camera"));
        assert_eq!(group("input/event2"), Some("input"));
        assert_eq!(group("input/js0"), Some("gamepad"));
        assert_eq!(group("snd/pcmC0D0p"), Some("audio"));
        assert_eq!(group("tty1"), None);
        assert!(OPEN_TO_ALL.contains(&"fuse"));
    }

    /// As the kernel lists them for a DualShock 4 on hid-playstation, its
    /// motion sensors, an Xbox controller on xpad, a mouse, a keyboard, a
    /// touchpad and a VM's pointer.
    #[test]
    fn game_controllers_are_told_apart() {
        let dualshock = "3fff000000000000 0 0 0 0";
        let sensors_props = "40";
        let xbox = "7cdb000000000000 0 0 0 0";
        let mouse = "1f0000 0 0 0 0";
        let keyboard = "fffffffffffffffe";
        let touchpad = "e520 10000 0 0 0 0";
        assert!(controller(dualshock, "0"));
        assert!(controller("0", sensors_props));
        assert!(controller(xbox, "0"));
        assert!(!controller(mouse, "0"));
        assert!(!controller(keyboard, "0"));
        assert!(!controller(touchpad, "5"));
        // A VM's USB tablet: a joystick to the kernel, a pointer to us.
        assert!(!controller("70000 0 0 0 0", "0"));
        assert!(!controller("", ""));
    }

    #[test]
    fn a_controller_s_hidraw_is_the_games_and_a_keyboard_s_is_nobody_s() {
        let sys = std::env::temp_dir().join(format!("saule-seat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sys);
        let input = |hidraw: &str, name: &str, keys: &str| {
            let dir = sys.join("class/hidraw").join(hidraw).join("device/input").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::create_dir_all(dir.join("capabilities")).unwrap();
            std::fs::write(dir.join("capabilities/key"), keys).unwrap();
            std::fs::write(dir.join("properties"), "0").unwrap();
        };
        // A DualSense: its gamepad's buttons (BTN_SOUTH… 0x130–0x13e), and
        // its touchpad, which has BTN_LEFT and BTN_TOUCH.
        input("hidraw2", "input20", "7fdb000000000000 0 0 0 0");
        input("hidraw2", "input22", "2420 0 0 0 0 10000 0 0 0 0 0 0 0");
        // A keyboard: letters.
        input("hidraw0", "input3", "1000000000007 ff9f207ac14057ff febeffdfffefffff fffffffffffffffe");
        assert!(hid_controller(&sys, "hidraw2"));
        assert!(!hid_controller(&sys, "hidraw0"));
        assert!(!hid_controller(&sys, "hidraw9"), "gone");
        // Looked at again as its event12 comes.
        std::fs::create_dir_all(sys.join("class/input/event12/device/device/hidraw/hidraw2")).unwrap();
        assert_eq!(own_hidraws(&sys, "event12"), ["hidraw2"]);
        assert!(own_hidraws(&sys, "js0").is_empty());
        let _ = std::fs::remove_dir_all(&sys);
    }
}

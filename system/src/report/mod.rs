//! A report of the machine, for finding out why something does not work
//! on it.
//!
//! One text file: which system this is, what the computer is made of
//! (every PCI and USB device with its ids and the driver that took it, or
//! none), what draws the screen, what the kernel said while starting, and
//! what the session and its apps printed (init keeps that in
//! `/run/saule/session.log`). No document, name, password or network
//! name is in it.
//!
//! Asked for with `report NOTES`: `NOTES` is what the asker knows and
//! this program does not (the window manager says what the screen is
//! drawn by), added as it is. The file is written to every drive that is
//! plugged in (`/run/media`), named for the moment; how that went is in
//! `report`:
//!
//!   written N NAME|none      how many drives the Nth report was written
//!                            to under NAME, or that there was no drive
//!   sent N|off|failed WHY    the Nth report sent over the internet too
//!                            (`send.rs`), not (no key), or why not
//!   at SECONDS               when the last report was done (Unix time)
//!   making yes|no            whether one is being made now; asked for
//!                            again meanwhile, none more is

mod hardware;
mod memory;
mod processes;
mod smaps;
mod text;

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::files;
use hardware::*;
use memory::*;
use processes::*;
use text::*;

pub(crate) use processes::{Thread, busy_now, threads};

const BUSYBOX: &str = "/usr/bin/busybox";
const MEDIA: &str = "/run/media";

/// The most of any one file or command's output that goes in, in bytes:
/// its end, where the latest is.
const MOST: usize = 256 * 1024;

pub struct Report {
    made: u32,
    said: Arc<Mutex<Said>>,
}

/// What `report` says.
#[derive(Clone)]
struct Said {
    written: String,
    sent: String,
    at: u64,
    making: bool,
}

impl Said {
    fn say(&self) {
        files::say(
            "report",
            &[
                format!("written {}", self.written),
                format!("sent {}", self.sent),
                format!("at {}", self.at),
                format!("making {}", if self.making { "yes" } else { "no" }),
            ],
        );
    }
}

pub fn start() -> Report {
    let said = Said { written: "0 none".to_string(), sent: "off".to_string(), at: 0, making: false };
    said.say();
    Report { made: 0, said: Arc::new(Mutex::new(said)) }
}

impl Report {
    /// Make a report, in a thread of its own: it watches the machine for
    /// [`NOW`] first, and the rest of what this program does (the volume,
    /// the brightness) does not wait for it.
    pub fn ask(&mut self, notes: &str) {
        {
            let Ok(mut said) = self.said.lock() else { return };
            if said.making {
                return;
            }
            said.making = true;
            said.say();
        }
        self.made += 1;
        let made = self.made;
        let notes = notes.to_string();
        let shared = self.said.clone();
        std::thread::spawn(move || {
            let moment = stamp();
            let name = format!("saule-report-{moment}.txt");
            let text = gather(&notes);
            let mut drives = 0;
            if let Ok(entries) = fs::read_dir(MEDIA) {
                for entry in entries.flatten() {
                    if fs::write(entry.path().join(&name), &text).is_ok() {
                        drives += 1;
                        firmware_tables(Path::new(TABLES), &entry.path().join(format!("saule-firmware-{moment}")));
                    }
                }
            }
            // On the drive before it is said to be: a drive is often
            // pulled out the moment the notice shows.
            let _ = Command::new(BUSYBOX).arg("sync").status();
            // Over the internet too, where the key to send with has come.
            let sent = match crate::send::key() {
                None => "off".to_string(),
                Some(key) => match crate::send::send(&key, &name, &moment, &text) {
                    Ok(()) => format!("{made}"),
                    Err(why) => format!("failed {why}"),
                },
            };
            let written = if drives > 0 { name } else { "none".to_string() };
            if let Ok(mut said) = shared.lock() {
                said.written = format!("{made} {written}");
                said.sent = sent;
                said.at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                said.making = false;
                said.say();
            }
        });
    }
}

/// The moment, for the file's name: "2026-11-25-184502".
fn stamp() -> String {
    let out = Command::new(BUSYBOX)
        .args(["date", "+%Y-%m-%d-%H%M%S"])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();
    if out.is_empty() {
        "now".to_string()
    } else {
        out
    }
}

/// How long the machine is watched for what is busy now, before anything
/// else is gathered (which is work of its own).
const NOW: std::time::Duration = std::time::Duration::from_secs(5);

fn gather(notes: &str) -> String {
    let before = threads(Path::new("/proc"));
    let stat_before = read("/proc/stat");
    std::thread::sleep(NOW);
    let now = busy_now(
        &before,
        &threads(Path::new("/proc")),
        &stat_before,
        &read("/proc/stat"),
        NOW.as_secs_f64(),
    );
    let mut text = String::new();
    let _ = writeln!(text, "Saule Linux report");
    section(&mut text, "System");
    line(&mut text, "version", &first_line("/etc/saule-release"));
    line(&mut text, "kernel", &first_line("/proc/version"));
    line(&mut text, "options", &first_line("/proc/cmdline"));
    line(&mut text, "up", &first_line("/proc/uptime"));
    for note in notes.split(';') {
        if let Some((name, value)) = note.trim().split_once('=') {
            line(&mut text, name.trim(), value.trim());
        }
    }

    section(&mut text, "Computer");
    for name in [
        "sys_vendor",
        "product_name",
        "product_version",
        "board_name",
        "bios_version",
        "bios_date",
    ] {
        line(
            &mut text,
            name,
            &first_line(&format!("/sys/class/dmi/id/{name}")),
        );
    }
    let cpu = read("/proc/cpuinfo");
    line(&mut text, "processor", &field(&cpu, "model name"));
    line(
        &mut text,
        "threads",
        &cpu.matches("processor\t").count().to_string(),
    );
    line(&mut text, "flags", &field(&cpu, "flags"));
    let memory = read("/proc/meminfo");
    for name in ["MemTotal", "MemFree", "MemAvailable", "Shmem", "SwapTotal"] {
        line(&mut text, name, &field(&memory, name));
    }

    section(
        &mut text,
        "PCI devices (address class vendor:device driver)",
    );
    text.push_str(&pci(Path::new("/sys/bus/pci/devices")));

    section(&mut text, "USB devices (vendor:product name driver)");
    text.push_str(&usb(Path::new("/sys/bus/usb/devices")));

    // A tablet's Wi-Fi is on SDIO, on none of the buses above.
    section(&mut text, "SDIO devices (address vendor:device class driver)");
    text.push_str(&sdio(Path::new("/sys/bus/sdio/devices")));

    section(
        &mut text,
        "Sensors (name, readings x y z as the report was made, mount matrix)",
    );
    text.push_str(&sensors(Path::new("/sys/bus/iio/devices")));

    // What the firmware boots: its entries, as the installer left them.
    section(&mut text, "UEFI boot entries");
    text.push_str(&boot_entries(Path::new("/sys/firmware/efi")));

    section(&mut text, "Screens and graphics");
    // Each chip by name, its driver and whether it is powered; what init
    // gave each (`../init/src/graphics`); NVIDIA's own driver, if loaded.
    text.push_str(&graphics_chips(Path::new("/sys/bus/pci/devices"), &read("/usr/share/misc/pci.ids")));
    for given in read("/run/saule/graphics").lines() {
        line(&mut text, "init", given);
    }
    // The driver chosen in Settings and how fetching its files went, with
    // why it failed (`../graphics.rs`).
    for said in read(&format!("{}/graphics", crate::files::FOLDER)).lines() {
        line(&mut text, "system", said);
    }
    if let Some(version) = read("/proc/driver/nvidia/version").lines().next() {
        line(&mut text, "nvidia", version);
    }
    for (name, _) in sorted("/sys/class/drm") {
        let folder = format!("/sys/class/drm/{name}");
        let status = first_line(&format!("{folder}/status"));
        let modes = read(&format!("{folder}/modes"));
        let first_mode = modes.lines().next().unwrap_or("");
        let _ = writeln!(text, "{name} {status} {first_mode}");
    }
    // The driver pack's own Mesa (what Saule programs draw with), then
    // what the system's library search finds (the command-line tools').
    for folder in [
        "/usr/lib/saule/gl",
        "/usr/lib/x86_64-linux-gnu/dri",
        "/usr/lib/dri",
        "/usr/lib/x86_64-linux-gnu",
    ] {
        let names: Vec<String> = sorted(folder)
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| {
                folder.ends_with("dri")
                    || name.contains("EGL")
                    || name.contains("gallium")
                    || name.contains("gbm")
            })
            .collect();
        line(&mut text, folder, &names.join(" "));
    }
    for (name, _) in sorted("/sys/class/backlight") {
        line(&mut text, "backlight", &name);
    }

    section(&mut text, "Network, sound, input, power");
    for (name, path) in sorted("/sys/class/net") {
        let driver = link_name(&path.join("device/driver"));
        let state = first_line(&format!("/sys/class/net/{name}/operstate"));
        let wireless = if path.join("wireless").exists() || path.join("phy80211").exists() {
            " wireless"
        } else {
            ""
        };
        let _ = writeln!(text, "net {name} {driver} {state}{wireless}");
    }
    for card in read("/proc/asound/cards").lines() {
        let _ = writeln!(text, "sound {}", card.trim());
    }
    // Every dial and switch as it is, and what is playing at what rate.
    for line in crate::sound::describe().lines() {
        let _ = writeln!(text, "mixer {line}");
    }
    for input in read("/proc/bus/input/devices").lines() {
        if let Some(name) = input.strip_prefix("N: Name=") {
            let _ = writeln!(text, "input {name}");
        }
    }
    for (name, path) in sorted("/sys/class/power_supply") {
        let kind = first_line(&path.join("type").to_string_lossy());
        let status = first_line(&path.join("status").to_string_lossy());
        let _ = writeln!(text, "power {name} {kind} {status}");
        // What a battery says of itself: how much it holds and how fast
        // that is changing, in whichever units it uses.
        let mut said = Vec::new();
        for field in [
            "online",
            "input_current_limit",
            "constant_charge_current",
            "health",
            "capacity",
            "energy_now",
            "energy_full",
            "power_now",
            "charge_now",
            "charge_full",
            "current_now",
            "voltage_now",
        ] {
            let value = first_line(&path.join(field).to_string_lossy());
            if !value.is_empty() {
                said.push(format!("{field}={value}"));
            }
        }
        if !said.is_empty() {
            let _ = writeln!(text, "power {name}: {}", said.join(" "));
        }
    }
    // The USB connector as the kernel sees it: which cable is in (a
    // charger's kind, or a device for the computer to drive, by the ID
    // pin). A charger's input is turned off while the ID pin says a
    // device is in, so a wrong reading there stops the charging.
    for (name, path) in sorted("/sys/class/extcon") {
        let called = first_line(&path.join("name").to_string_lossy());
        let state = read(&path.join("state").to_string_lossy());
        let state: Vec<&str> = state.lines().map(str::trim).collect();
        let _ = writeln!(text, "extcon {name} {called} {}", state.join(" "));
    }
    // The firmware's devices, each with its hardware ID and whether it
    // is there (`status`: 15 present and on, 0 absent): what the
    // firmware has for the USB port (INT3496's ID pin and VBUS, a power
    // resource of its own) decides how its power is switched.
    let _ = writeln!(text, "acpi {}", acpi_devices(Path::new("/sys/bus/acpi/devices")));
    // The charger chip's own word on its USB input, and whether the
    // firmware's handler for the port's ID pin has run (`charger_chip`).
    text.push_str(&charger_chip(Path::new("/sys/kernel/debug"), &read("/proc/interrupts")));
    // The processor's speed and the limit set on it (Low power mode).
    for field in [
        "scaling_cur_freq",
        "scaling_max_freq",
        "cpuinfo_min_freq",
        "cpuinfo_max_freq",
        "scaling_governor",
    ] {
        let value = first_line(&format!("/sys/devices/system/cpu/cpu0/cpufreq/{field}"));
        if !value.is_empty() {
            let _ = writeln!(text, "cpu0 {field} {value}");
        }
    }
    // Each disk's request order (the one in use is in brackets), and
    // whether the multi-generational LRU is on (init's `standing.rs` and
    // `swap.rs`).
    for (name, path) in sorted("/sys/block") {
        let order = first_line(&path.join("queue/scheduler").to_string_lossy());
        if !order.is_empty() && !name.starts_with("loop") {
            let _ = writeln!(text, "disk {name} order {order}");
        }
    }
    for (field, path) in [
        ("lru_gen", "/sys/kernel/mm/lru_gen/enabled"),
        ("lru_gen min_ttl_ms", "/sys/kernel/mm/lru_gen/min_ttl_ms"),
        ("swappiness", "/proc/sys/vm/swappiness"),
    ] {
        let value = first_line(path);
        if !value.is_empty() {
            let _ = writeln!(text, "memory {field} {value}");
        }
    }
    for name in ["power", "sound", "display", "clock", "update", "disks", "bluetooth"] {
        for said in read(&format!("{}/{name}", files::FOLDER)).lines() {
            let _ = writeln!(text, "state {name}: {said}");
        }
    }

    section(&mut text, "Programs");
    text.push_str(&end_of(&run(&["ps"])));

    section(&mut text, "Processor use in the 5 seconds before the report, by thread");
    text.push_str(&now);

    section(&mut text, "Processor time by program, since each started");
    text.push_str(&busy(Path::new("/proc")));

    section(&mut text, "What each web page process has loaded for video and drawing");
    text.push_str(&web_engine(
        &read("/data/system/var/lib/pkg/installed"),
        Path::new("/data/system/var/cache/pkg/incoming/index").exists(),
        &read("/run/saule/system/tools"),
    ));
    text.push_str(&web_loaded(Path::new("/proc")));

    section(&mut text, "Memory by program");
    text.push_str(&memory_by_program(Path::new("/proc")));

    section(&mut text, "Where each Saule program's time went");
    text.push_str(&profiles(Path::new("/tmp")));

    section(&mut text, "Processor spikes since the system started (busy threads in the 2 s after)");
    text.push_str(&end_of(&read(crate::watch::SPIKES)));

    section(&mut text, "Battery, processor and memory, a line a minute (kept across starts)");
    text.push_str(&end_of(&read(crate::watch::HISTORY)));

    section(&mut text, "The window manager's flight recorder (frames, touches, gestures, what changed)");
    text.push_str(&end_of(&flight()));

    section(&mut text, "What Bluetooth said (bluetoothd, and each search)");
    text.push_str(&end_of(&crate::bluetooth::strip_colours(&read(crate::bluetooth::LOG))));

    section(&mut text, "Why the last report was not sent (what git said)");
    text.push_str(&end_of(&read(crate::send::FAILED)));

    section(&mut text, "What init said");
    text.push_str(&end_of(&read("/run/saule/init.log")));

    section(&mut text, "What the session and its apps printed, before");
    text.push_str(&end_of(&read("/run/saule/session.log.old")));
    section(&mut text, "What the session and its apps printed");
    text.push_str(&end_of(&read("/run/saule/session.log")));

    section(&mut text, "What the kernel said");
    text.push_str(&end_of(&run(&["dmesg"])));
    text
}

/// The window manager's flight recorder (its `Flight`): written to the
/// session's own folder, `/run/user/ID` (else `/tmp`) as it asks for the
/// report.
fn flight() -> String {
    let mut found = Vec::new();
    for (_, folder) in sorted("/run/user") {
        found.push(folder.join("saule-flight.log"));
    }
    found.push(std::path::PathBuf::from("/tmp/saule-flight.log"));
    found
        .iter()
        .map(|path| read(&path.to_string_lossy()))
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

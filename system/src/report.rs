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

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::files;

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

/// Where the kernel shows the firmware's ACPI tables.
const TABLES: &str = "/sys/firmware/acpi/tables";

/// The firmware's tables of what the machine has and how its devices are
/// switched (DSDT, SSDT1, SSDT2 …), copied into `to`, to be read with
/// `iasl -d`: where the report cannot say why something does not work
/// (the port charging, for one), these do. A few hundred kilobytes.
fn firmware_tables(tables: &Path, to: &Path) {
    let names: Vec<String> = fs::read_dir(tables)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name == "DSDT" || name.starts_with("SSDT"))
        .collect();
    if names.is_empty() || fs::create_dir_all(to).is_err() {
        return;
    }
    for name in names {
        if let Ok(bytes) = fs::read(tables.join(&name)) {
            let _ = fs::write(to.join(format!("{name}.dat")), bytes);
        }
    }
}

/// "INT33F4:00 15, INT3496:00 0, …": every firmware device with its
/// status, those the firmware does not give one as "?".
fn acpi_devices(root: &Path) -> String {
    let mut all = Vec::new();
    for (name, path) in sorted(&root.to_string_lossy()) {
        let status = first_line(&path.join("status").to_string_lossy());
        let status = if status.is_empty() { "?".to_string() } else { status };
        all.push(format!("{name} {status}"));
    }
    all.join(", ")
}

/// What the AXP288 charger chip says of its USB input, read through the
/// kernel's register map in debugfs (mounted where it isn't): register
/// 0x00 (bit 5 power at the port, bit 4 usable), 0x01 and 0x30 (bit 7:
/// the input shut, as it is while the port powers a stick). Then the
/// firmware's event pins (GPO2 0x12 is the Iconia W1-810's USB ID pin)
/// with their level, and how often each has fired.
fn charger_chip(debug: &Path, interrupts: &str) -> String {
    if fs::read_dir(debug).map(|mut d| d.next().is_none()).unwrap_or(false) {
        let at = std::ffi::CString::new(debug.as_os_str().as_encoded_bytes()).unwrap_or_default();
        let kind = c"debugfs";
        // SAFETY: NUL-terminated strings that outlive the call.
        unsafe { libc::mount(kind.as_ptr(), at.as_ptr(), kind.as_ptr(), libc::MS_RDONLY, std::ptr::null()) };
    }
    let mut text = String::new();
    for (name, path) in sorted(&debug.join("regmap").to_string_lossy()) {
        if !name.contains("INT33F4") {
            continue;
        }
        let registers = read(&path.join("registers").to_string_lossy());
        let _ = writeln!(text, "pmic {name} {}", pmic_registers(&registers));
    }
    for line in read(&debug.join("gpio").to_string_lossy()).lines() {
        if line.contains("ACPI:") {
            let _ = writeln!(text, "gpio {}", line.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    }
    for line in interrupts.lines() {
        if line.contains("ACPI:Event") {
            let words: Vec<&str> = line.split_whitespace().collect();
            let fired: u64 = words.iter().skip(1).map_while(|w| w.parse::<u64>().ok()).sum();
            let _ = writeln!(text, "irq {} fired {fired}", words.first().unwrap_or(&"?").trim_end_matches(':'));
        }
    }
    text
}

/// Registers 0x00, 0x01 and 0x30 from a regmap dump ("30: 81" a line),
/// with what 0x00 and 0x30 say of the USB input.
fn pmic_registers(dump: &str) -> String {
    let value = |at: &str| {
        dump.lines()
            .find_map(|line| line.strip_prefix(&format!("{at}: ")))
            .and_then(|v| u8::from_str_radix(v.trim(), 16).ok())
    };
    let (status, mode, ipsout) = (value("00"), value("01"), value("30"));
    let hex = |v: Option<u8>| v.map(|v| format!("{v:02x}")).unwrap_or("-".into());
    let mut said = format!("00={} 01={} 30={}", hex(status), hex(mode), hex(ipsout));
    if let Some(v) = status {
        said.push_str(match (v & 0x20 != 0, v & 0x10 != 0) {
            (false, _) => "; nothing at the port",
            (true, false) => "; power at the port, not usable",
            (true, true) => "; power at the port, usable",
        });
    }
    if let Some(v) = ipsout {
        said.push_str(if v & 0x80 != 0 { "; input shut (bit 7)" } else { "; input open" });
    }
    said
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

/// Every PCI device under `root`, a line each, in the order of their
/// addresses.
fn pci(root: &Path) -> String {
    let mut text = String::new();
    for (address, path) in sorted(&root.to_string_lossy()) {
        let value = |file: &str| first_line(&path.join(file).to_string_lossy()).replace("0x", "");
        let driver = link_name(&path.join("driver"));
        let driver = if driver.is_empty() {
            "(no driver)".to_string()
        } else {
            driver
        };
        let _ = writeln!(
            text,
            "{address} {} {}:{} {driver}",
            value("class"),
            value("vendor"),
            value("device")
        );
    }
    text
}

/// Every USB device under `root` (not its interfaces, nor the hubs' own
/// ports), a line each.
fn usb(root: &Path) -> String {
    let mut text = String::new();
    for (name, path) in sorted(&root.to_string_lossy()) {
        let value = |file: &str| first_line(&path.join(file).to_string_lossy());
        let vendor = value("idVendor");
        if vendor.is_empty() {
            continue;
        }
        // What took its first interface, which is what a device with one
        // job has.
        let driver = sorted(&path.to_string_lossy())
            .into_iter()
            .filter(|(inner, _)| inner.starts_with(&format!("{name}:")))
            .map(|(_, inner)| link_name(&inner.join("driver")))
            .find(|driver| !driver.is_empty())
            .unwrap_or_else(|| "(no driver)".to_string());
        let _ = writeln!(
            text,
            "{vendor}:{} {} {} {driver}",
            value("idProduct"),
            value("manufacturer"),
            value("product")
        );
    }
    text
}

fn sdio(root: &Path) -> String {
    let mut text = String::new();
    for (name, path) in sorted(&root.to_string_lossy()) {
        let value = |file: &str| first_line(&path.join(file).to_string_lossy());
        let mut driver = link_name(&path.join("driver"));
        if driver.is_empty() {
            driver = "(no driver)".to_string();
        }
        let vendor = value("vendor").trim_start_matches("0x").to_string();
        let device = value("device").trim_start_matches("0x").to_string();
        let _ = writeln!(text, "{name} {vendor}:{device} {} {driver}", value("class"));
    }
    text
}

/// Each IIO sensor that measures acceleration: what it reads now, along
/// each of its axes, and how it lies in the machine as the kernel says
/// ("" where the firmware does not say). The window manager turns the
/// screen from these.
fn sensors(root: &Path) -> String {
    let mut text = String::new();
    for (name, path) in sorted(&root.to_string_lossy()) {
        let value = |file: &str| first_line(&path.join(file).to_string_lossy());
        let x = value("in_accel_x_raw");
        if x.is_empty() {
            continue;
        }
        let mut matrix = value("in_accel_mount_matrix");
        if matrix.is_empty() {
            matrix = value("mount_matrix");
        }
        let _ = writeln!(
            text,
            "{name} {}: {x} {} {} ({matrix})",
            value("name"),
            value("in_accel_y_raw"),
            value("in_accel_z_raw"),
        );
    }
    text
}

/// The UEFI firmware's width, boot order and entries, each with the
/// partition and file it starts; or that a BIOS started the machine.
/// The variables are reached through efivarfs, mounted where it isn't.
fn boot_entries(efi: &Path) -> String {
    if !efi.is_dir() {
        return "started by a BIOS\n".into();
    }
    let variables = efi.join("efivars");
    if fs::read_dir(&variables).map(|mut d| d.next().is_none()).unwrap_or(true) {
        let at = std::ffi::CString::new(variables.as_os_str().as_encoded_bytes()).unwrap_or_default();
        let kind = c"efivarfs";
        // SAFETY: NUL-terminated strings that outlive the call.
        unsafe { libc::mount(kind.as_ptr(), at.as_ptr(), kind.as_ptr(), libc::MS_RDONLY, std::ptr::null()) };
    }
    let mut text = String::new();
    let _ = writeln!(text, "width: {} bits", first_line(&efi.join("fw_platform_size").to_string_lossy()));
    let global = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
    let value = |name: &str| fs::read(variables.join(format!("{name}-{global}"))).ok().map(|b| b.get(4..).unwrap_or_default().to_vec());
    let numbers = |bytes: &[u8]| -> String {
        bytes.chunks_exact(2).map(|c| format!("{:04X}", u16::from_le_bytes([c[0], c[1]]))).collect::<Vec<_>>().join(",")
    };
    let _ = writeln!(text, "current: {}", value("BootCurrent").map(|b| numbers(&b)).unwrap_or("-".into()));
    let _ = writeln!(text, "order: {}", value("BootOrder").map(|b| numbers(&b)).unwrap_or("-".into()));
    let mut names: Vec<String> = fs::read_dir(&variables)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    for name in names {
        let Some(entry) = name.strip_suffix(&format!("-{global}")) else { continue };
        let is_entry = entry.len() == 8 && entry.starts_with("Boot") && entry[4..].chars().all(|c| c.is_ascii_hexdigit());
        if !is_entry {
            continue;
        }
        if let Some(bytes) = value(entry) {
            let _ = writeln!(text, "{entry} {}", load_option(&bytes));
        }
    }
    text
}

/// An `EFI_LOAD_OPTION`, told: active or not, its name, and the nodes of
/// its device path that say where (a partition, a file), the rest by type.
fn load_option(option: &[u8]) -> String {
    if option.len() < 6 {
        return "(too short)".into();
    }
    let attributes = u32::from_le_bytes([option[0], option[1], option[2], option[3]]);
    let path_length = u16::from_le_bytes([option[4], option[5]]) as usize;
    let utf16 = |bytes: &[u8]| -> (String, usize) {
        let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
        (String::from_utf16_lossy(&units), units.len() * 2 + 2)
    };
    let (name, used) = utf16(&option[6..]);
    let path = option.get(6 + used..6 + used + path_length).unwrap_or_default();
    let mut nodes = Vec::new();
    let mut at = 0;
    while at + 4 <= path.len() {
        let (kind, sub) = (path[at], path[at + 1]);
        let length = u16::from_le_bytes([path[at + 2], path[at + 3]]) as usize;
        if length < 4 || at + length > path.len() || kind == 0x7F {
            break;
        }
        let node = &path[at + 4..at + length];
        nodes.push(match (kind, sub) {
            (4, 1) if node.len() >= 38 => format!(
                "partition {} {}",
                u32::from_le_bytes([node[0], node[1], node[2], node[3]]),
                if node[37] == 2 { "GPT" } else { "MBR" }
            ),
            (4, 4) => utf16(node).0,
            _ => format!("{kind}/{sub}"),
        });
        at += length;
    }
    let active = if attributes & 1 != 0 { "" } else { " (inactive)" };
    format!("\"{name}\"{active} {}", nodes.join(" "))
}

/// A process's nice, from its `/proc/PID/stat`: the 19th field, counted
/// past the name in brackets (which may hold spaces).
fn nice_of(stat: &str) -> String {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(16))
        .unwrap_or("")
        .to_string()
}

/// The memory each program holds (resident, and swapped out), the
/// biggest first, a megabyte or more; then how full swap is, and the
/// compressed swap in memory: what it holds and what that takes.
/// The window manager's memory group (init's `groups.rs`): what it holds
/// and has in swap, what is kept of it, who is in it, and how often the
/// kernel took from it all the same (`low`, `min` in `memory.events`).
fn window_managers_group(group: &Path) -> String {
    if !group.join("cgroup.procs").exists() {
        return "window manager's memory group: none\n".to_string();
    }
    let get = |name: &str| read(&group.join(name).to_string_lossy()).trim().to_string();
    let mb = |name: &str| match get(name).parse::<f64>() {
        Ok(n) => format!("{:.0} MB", n / 1048576.0),
        Err(_) => get(name),
    };
    let events: Vec<String> = get("memory.events")
        .lines()
        .filter(|l| l.starts_with("low ") || l.starts_with("min ") || l.starts_with("oom "))
        .map(|l| l.to_string())
        .collect();
    let procs: Vec<String> = get("cgroup.procs").lines().map(|l| l.to_string()).collect();
    format!(
        "window manager's memory group: holds {}, swapped {}, never taken {}, kept {}; taken from anyway: {}; processes {}\n",
        mb("memory.current"),
        mb("memory.swap.current"),
        mb("memory.min"),
        mb("memory.low"),
        events.join(", "),
        procs.join(" ")
    )
}

fn memory_by_program(proc: &Path) -> String {
    let kb = |status: &str, field: &str| -> f64 {
        status
            .lines()
            .find(|l| l.starts_with(field))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|n| n.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // Of what is resident: the program's own (its heap: an interpreter's
    // objects), the files it maps (its code, its fonts), and what it
    // shares (pictures it hands the graphics chip, a window's pixels).
    let mb = |status: &str, field: &str| kb(status, field) / 1024.0;
    let mut rows: Vec<(f64, f64, String)> = Vec::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let status = read(&entry.path().join("status").to_string_lossy());
        let (resident, swapped) = (
            kb(&status, "VmRSS:") / 1024.0,
            kb(&status, "VmSwap:") / 1024.0,
        );
        if resident + swapped < 1.0 {
            continue;
        }
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        let command: String = command.trim().chars().take(100).collect();
        // Its standing (init's `standing.rs`): nice, and the score that
        // says who is ended first when memory runs out.
        let nice = nice_of(&read(&entry.path().join("stat").to_string_lossy()));
        let score = first_line(&entry.path().join("oom_score_adj").to_string_lossy());
        let (own, files, shared) = (
            mb(&status, "RssAnon:"),
            mb(&status, "RssFile:"),
            mb(&status, "RssShmem:"),
        );
        rows.push((
            resident,
            swapped,
            format!("{own:5.0} {files:5.0} {shared:6.0}   {nice:>4} {score:>5} {pid:>5} {command}"),
        ));
    }
    rows.sort_by(|a, b| (b.0 + b.1).total_cmp(&(a.0 + a.1)));
    let mut text = String::from("  resident  swapped    own files shared   nice score   pid\n");
    for (resident, swapped, who) in rows {
        let _ = writeln!(text, "{resident:7.0} MB {swapped:5.0} MB  {who}");
    }
    text.push_str(&read(&proc.join("swaps").to_string_lossy()));
    text.push_str(&window_managers_group(Path::new("/sys/fs/cgroup/window-manager")));
    // zram's mm_stat: what was put in, what that came to, and the memory
    // it takes, in bytes.
    let stat: Vec<f64> = read("/sys/block/zram0/mm_stat")
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    if stat.len() >= 3 {
        let mb = |n: f64| n / 1048576.0;
        let _ = writeln!(
            text,
            "zram: {:.0} MB held in {:.0} MB ({:.0} MB of memory)",
            mb(stat[0]),
            mb(stat[1]),
            mb(stat[2])
        );
    }
    text
}

/// Each program that has used the processor for a tenth of a second or
/// more: the seconds it has, its share of the time since it started (of
/// one core: two cores busy are 200%), and its command; busiest first. And
/// the kernel's own time, all of it, from `/proc/stat`.
/// For each of WebKit's processes, the libraries it has mapped that say
/// how it plays video and draws: GStreamer's plugins (`libgstva` is the
/// chip decoding, `libgstlibav` and `libgstvpx` the processor), VA-API and
/// its driver, Mesa's drivers, libvpx and libavcodec.
/// Which web engine is installed (pkg's list of what is), whether an
/// update's is still waiting to go in, and how the install stands.
fn web_engine(installed: &str, waiting: bool, tools: &str) -> String {
    let version = installed
        .lines()
        .find_map(|line| line.strip_prefix("saule-webkit\t"))
        .and_then(|rest| rest.split('\t').next())
        .unwrap_or("none");
    let state = tools
        .lines()
        .find_map(|line| line.strip_prefix("state\t"))
        .unwrap_or("unknown");
    format!(
        "  engine installed: saule-webkit {version}; an update's waiting to go in: {}; tools: {state}\n",
        if waiting { "yes" } else { "no" }
    )
}

fn web_loaded(proc: &Path) -> String {
    let mut text = String::new();
    let mut pids: Vec<u32> = fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .collect();
    pids.sort_unstable();
    for pid in pids {
        let folder = proc.join(pid.to_string());
        let command = read(&folder.join("cmdline").to_string_lossy()).replace('\0', " ");
        let command = command.trim();
        if !command.contains("wpe-webkit-2.0/WPE") || command.starts_with("/usr/bin/bwrap") {
            continue;
        }
        let maps = read(&folder.join("maps").to_string_lossy());
        let mut names: Vec<&str> = maps
            .lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .filter_map(|path| path.rsplit('/').next())
            .filter(|name| {
                name.starts_with("libgst")
                    && (name.contains("va") || name.contains("libav") || name.contains("vpx") || name.contains("dav1d") || name.contains("openh264") || name.contains("gl"))
                    || name.ends_with("_drv_video.so")
                    || name.ends_with("_dri.so")
                    || name.starts_with("libgallium")
                    || name.starts_with("libva")
                    || name.starts_with("libvpx")
                    || name.starts_with("libavcodec")
                    || name.starts_with("libdav1d")
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        let _ = writeln!(text, "{pid:>5} {command}");
        if names.is_empty() {
            let _ = writeln!(text, "      none of them");
        } else {
            let _ = writeln!(text, "      {}", names.join(" "));
        }
    }
    if text.is_empty() {
        text.push_str("no web page process running\n");
    }
    text
}

fn busy(proc: &Path) -> String {
    // The kernel counts in ticks of this many a second (`USER_HZ`), which
    // is 100 on every architecture Saule Linux runs on.
    const TICKS: f64 = 100.0;
    let up = read(&proc.join("uptime").to_string_lossy())
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut rows: Vec<(f64, f64, String)> = Vec::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let stat = read(&entry.path().join("stat").to_string_lossy());
        // The command, in brackets, can hold spaces: what follows it is
        // read from after its closing bracket.
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let number = |i: usize| {
            rest.get(i)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        // Fields 14, 15 and 22 of stat(5), counted from the state (3).
        let used = (number(11) + number(12)) / TICKS;
        let started = number(19) / TICKS;
        if used < 0.1 {
            continue;
        }
        let lived = (up - started).max(0.01);
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        let command = if command.trim().is_empty() {
            stat[stat.find('(').map_or(0, |i| i + 1)..close].to_string()
        } else {
            command.trim().to_string()
        };
        rows.push((used, used / lived * 100.0, format!("{pid:>5} {command}")));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut text = String::new();
    for (used, share, who) in rows {
        let _ = writeln!(text, "{used:8.1} s {share:5.1}%  {who}");
    }
    // The first line of /proc/stat: user, nice, system, idle, iowait,
    // irq, softirq, … in ticks, every core together.
    let all = read(&proc.join("stat").to_string_lossy());
    let ticks: Vec<f64> = all
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if ticks.len() >= 7 {
        let total: f64 = ticks.iter().sum::<f64>().max(1.0);
        let share = |i: usize| ticks[i] / total * 100.0;
        let _ = writeln!(
            text,
            "all cores: user {:.1}%, system {:.1}%, interrupts {:.1}%, waiting for disks {:.1}%, idle {:.1}%",
            share(0) + share(1),
            share(2),
            share(5) + share(6),
            share(4),
            share(3)
        );
    }
    text
}

/// One thread's processor time so far, in ticks: in programs (user) and
/// in the kernel for it (system); and who it is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Thread {
    user: u64,
    system: u64,
    /// The process's number and command, and the thread's own name.
    pid: u32,
    command: String,
    name: String,
}

/// Every thread of every process under `proc`, by thread number.
pub(crate) fn threads(proc: &Path) -> std::collections::HashMap<u32, Thread> {
    let mut all = std::collections::HashMap::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        for task in fs::read_dir(entry.path().join("task")).into_iter().flatten().flatten() {
            let Ok(tid) = task.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let stat = read(&task.path().join("stat").to_string_lossy());
            if let Some(thread) = thread_of(&stat, pid, &command) {
                all.insert(tid, thread);
            }
        }
    }
    all
}

/// A thread from its `stat` line: its name is in brackets (and may hold
/// spaces), utime and stime are fields 14 and 15.
fn thread_of(stat: &str, pid: u32, command: &str) -> Option<Thread> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat[open + 1..close].to_string();
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    let number = |i: usize| rest.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let command = if command.trim().is_empty() {
        format!("[{name}]")
    } else {
        command.trim().chars().take(90).collect()
    };
    Some(Thread {
        user: number(11),
        system: number(12),
        pid,
        command,
        name,
    })
}

/// What was busy between two looks: each thread that used the processor,
/// its share of one core, in programs and in the kernel; busiest first.
/// And the machine as a whole, from the two `/proc/stat`s.
pub(crate) fn busy_now(
    before: &std::collections::HashMap<u32, Thread>,
    after: &std::collections::HashMap<u32, Thread>,
    stat_before: &str,
    stat_after: &str,
    seconds: f64,
) -> String {
    let ticks = |stat: &str| -> Vec<u64> {
        stat.lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    let (a, b) = (ticks(stat_before), ticks(stat_after));
    let mut text = String::new();
    if a.len() >= 7 && b.len() >= 7 {
        let d: Vec<u64> = b.iter().zip(&a).map(|(b, a)| b.saturating_sub(*a)).collect();
        let total = d.iter().take(8).sum::<u64>().max(1) as f64;
        let share = |i: usize| d[i] as f64 / total * 100.0;
        let _ = writeln!(
            text,
            "all cores: user {:.1}%, system {:.1}%, interrupts {:.1}%, waiting for disks {:.1}%, idle {:.1}%",
            share(0) + share(1),
            share(2),
            share(5) + share(6),
            share(4),
            share(3)
        );
    }
    // Ticks are hundredths of a second: a share of one core over the
    // `seconds` between the two looks.
    let window = seconds * 100.0;
    let mut rows: Vec<(u64, String)> = Vec::new();
    for (tid, now) in after {
        let (user, system) = match before.get(tid) {
            Some(was) => (
                now.user.saturating_sub(was.user),
                now.system.saturating_sub(was.system),
            ),
            None => (now.user, now.system),
        };
        if user + system == 0 {
            continue;
        }
        let pct = |t: u64| t as f64 / window * 100.0;
        rows.push((
            user + system,
            format!(
                "{:5.1}%  user {:5.1}% kernel {:5.1}%  {:>5} {:<15} {}",
                pct(user + system),
                pct(user),
                pct(system),
                now.pid,
                now.name,
                now.command
            ),
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let _ = writeln!(
        text,
        "  of one core   in programs / in the kernel   pid thread          command"
    );
    for (_, row) in rows.into_iter().take(25) {
        let _ = writeln!(text, "{row}");
    }
    text
}

/// The start of each Saule program's own profile (`SAULE_PROFILE`, which a
/// stick made for finding out sets to `/tmp/saule-profile-%p.txt`): the
/// functions it spent most of its time in, under its command. Nothing
/// when no program keeps one.
fn profiles(tmp: &Path) -> String {
    /// Lines of each: the heading and the busiest functions.
    const LINES: usize = 34;
    let mut text = String::new();
    let mut files: Vec<_> = fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("saule-profile-")
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    for file in files {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let pid = name
            .trim_start_matches("saule-profile-")
            .trim_end_matches(".txt");
        let command = read(&format!("/proc/{pid}/cmdline")).replace('\0', " ");
        let command = if command.trim().is_empty() {
            "(ended)".to_string()
        } else {
            command.trim().to_string()
        };
        let _ = writeln!(text, "-- {pid} {command}");
        for line in read(&file.to_string_lossy()).lines().take(LINES) {
            let _ = writeln!(text, "{line}");
        }
    }
    text
}

fn section(text: &mut String, title: &str) {
    let _ = writeln!(text, "\n== {title} ==");
}

fn line(text: &mut String, name: &str, value: &str) {
    let _ = writeln!(text, "{name}: {value}");
}

fn read(path: &str) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

fn first_line(path: &str) -> String {
    read(path).lines().next().unwrap_or("").trim().to_string()
}

/// The value of the first `name : value` line of `text`, as
/// `/proc/cpuinfo` and `/proc/meminfo` write them.
fn field(text: &str, name: &str) -> String {
    text.lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
        .unwrap_or_default()
}

/// The entries of the folder `path`, by name.
fn sorted(path: &str) -> Vec<(String, std::path::PathBuf)> {
    let mut entries: Vec<_> = fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort();
    entries
}

/// The last part of what the link at `path` points to: a device's
/// `driver` link names its driver.
fn link_name(path: &Path) -> String {
    fs::read_link(path)
        .ok()
        .and_then(|to| {
            to.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

fn run(args: &[&str]) -> String {
    Command::new(BUSYBOX)
        .args(args)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

/// The end of `text`, from the start of a line, when it is longer than
/// [`MOST`]; with a line saying so.
fn end_of(text: &str) -> String {
    if text.len() <= MOST {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }
    let mut from = text.len() - MOST;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let rest = &text[from..];
    let rest = rest.split_once('\n').map_or(rest, |(_, after)| after);
    format!("(the end of it)\n{rest}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_window_managers_group_is_said_with_how_often_it_was_taken_from() {
        let group = std::env::temp_dir().join(format!("saule-report-group-{}", std::process::id()));
        let _ = fs::remove_dir_all(&group);
        fs::create_dir_all(&group).unwrap();
        fs::write(group.join("cgroup.procs"), "127\n").unwrap();
        fs::write(group.join("memory.current"), (80u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.swap.current"), "0").unwrap();
        fs::write(group.join("memory.min"), (112u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.low"), (256u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.events"), "low 3\nhigh 0\nmax 0\noom 0\noom_kill 0\nmin 0\n").unwrap();
        let said = window_managers_group(&group);
        assert!(said.contains("holds 80 MB, swapped 0 MB, never taken 112 MB, kept 256 MB"), "{said}");
        assert!(said.contains("low 3, oom 0, min 0"), "{said}");
        assert!(said.contains("processes 127"), "{said}");
        let _ = fs::remove_dir_all(&group);
        assert_eq!(window_managers_group(&group), "window manager's memory group: none\n");
    }

    #[test]
    fn a_boot_entry_is_told() {
        let mut option = vec![1, 0, 0, 0];
        let name: Vec<u8> = "Saule".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let mut path = vec![4, 1, 42, 0];
        path.extend_from_slice(&3u32.to_le_bytes());
        path.extend_from_slice(&[0; 16 + 16]);
        path.extend_from_slice(&[2, 2]);
        let file: Vec<u8> = "\\EFI\\BOOT\\BOOTIA32.EFI".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        path.extend_from_slice(&[4, 4]);
        path.extend_from_slice(&((4 + file.len()) as u16).to_le_bytes());
        path.extend_from_slice(&file);
        path.extend_from_slice(&[0x7F, 0xFF, 4, 0]);
        option.extend_from_slice(&(path.len() as u16).to_le_bytes());
        option.extend_from_slice(&name);
        option.extend_from_slice(&path);
        assert_eq!(load_option(&option), "\"Saule\" partition 3 GPT \\EFI\\BOOT\\BOOTIA32.EFI");
    }


    #[test]
    fn a_thread_s_share_is_of_one_core_over_the_window() {
        let stat = "5 (saule worker) S 1 5 5 0 -1 0 0 0 0 0 30 20 0 0 20 0 3 0 100";
        let was = super::thread_of(stat, 5, "/bin/saule run /bin/session").unwrap();
        assert_eq!((was.user, was.system, was.name.as_str()), (30, 20, "saule worker"));
        let mut now = was.clone();
        now.user += 250;
        now.system += 100;
        let before = std::collections::HashMap::from([(7, was)]);
        let after = std::collections::HashMap::from([(7, now)]);
        let text = super::busy_now(&before, &after, "cpu 0 0 0 0 0 0 0", "cpu 600 0 400 0 0 0 0", 5.0);
        assert!(text.contains("all cores: user 60.0%, system 40.0%"), "{text}");
        assert!(text.contains(" 70.0%  user  50.0% kernel  20.0%      5 saule worker"), "{text}");
    }

    #[test]
    fn the_programs_that_use_the_processor_are_listed_with_the_kernels_total() {
        // This test's own process has used some; the machine as a whole
        // has a first line in /proc/stat.
        let text = busy(Path::new("/proc"));
        assert!(
            text.lines()
                .last()
                .unwrap_or("")
                .starts_with("all cores: user "),
            "{text}"
        );
        for line in text.lines().filter(|l| !l.starts_with("all cores")) {
            let mut words = line.split_whitespace();
            assert!(
                words.next().unwrap().parse::<f64>().unwrap() >= 0.1,
                "{line}"
            );
            assert_eq!(words.next(), Some("s"), "{line}");
            assert!(words.next().unwrap().ends_with('%'), "{line}");
        }
    }

    use super::*;

    #[test]
    fn the_web_engine_is_named_with_its_version() {
        let installed = "libfoo\t1.0\tneeded\nsaule-webkit\t2.54.4-saule202612102050\tasked\n";
        let said = web_engine(installed, true, "state\tinstalling\ncount\t0\n");
        assert_eq!(
            said,
            "  engine installed: saule-webkit 2.54.4-saule202612102050; an update's waiting to go in: yes; tools: installing\n"
        );
        assert!(web_engine("", false, "").contains("saule-webkit none;"));
    }

    #[test]
    fn the_nice_is_read_past_a_name_with_spaces() {
        let stat = "89 (saule run x) S 1 89 89 0 -1 4194560 100 0 0 0 5 3 0 0 10 -10 3 0 200 1000 50";
        assert_eq!(nice_of(stat), "-10");
        assert_eq!(nice_of("nonsense"), "");
    }

    #[test]
    fn the_programs_holding_memory_are_listed_biggest_first() {
        let text = memory_by_program(Path::new("/proc"));
        let sizes: Vec<f64> = text
            .lines()
            .skip(1)
            .take_while(|l| l.contains(" MB "))
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                w[0].parse::<f64>().unwrap() + w[2].parse::<f64>().unwrap()
            })
            .collect();
        assert!(!sizes.is_empty(), "{text}");
        // Rounded each, so sorted to within a megabyte.
        assert!(sizes.windows(2).all(|p| p[0] + 1.0 >= p[1]), "{text}");
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("saule-report-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn pci_devices_are_listed_with_their_ids_and_drivers() {
        let root = folder("pci");
        for (address, class, vendor, device) in [
            ("0000:01:00.0", "0x030200", "0x10de", "0x139b"),
            ("0000:00:02.0", "0x030000", "0x8086", "0x191b"),
        ] {
            let at = root.join(address);
            fs::create_dir_all(&at).unwrap();
            fs::write(at.join("class"), format!("{class}\n")).unwrap();
            fs::write(at.join("vendor"), format!("{vendor}\n")).unwrap();
            fs::write(at.join("device"), format!("{device}\n")).unwrap();
        }
        std::os::unix::fs::symlink("../../drivers/i915", root.join("0000:00:02.0/driver")).unwrap();

        assert_eq!(
            pci(&root),
            "0000:00:02.0 030000 8086:191b i915\n0000:01:00.0 030200 10de:139b (no driver)\n"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn usb_devices_are_listed_without_their_interfaces() {
        let root = folder("usb");
        let device = root.join("1-4");
        fs::create_dir_all(device.join("1-4:1.0")).unwrap();
        fs::write(device.join("idVendor"), "0a5c\n").unwrap();
        fs::write(device.join("idProduct"), "219c\n").unwrap();
        fs::write(device.join("product"), "Bluetooth Module\n").unwrap();
        std::os::unix::fs::symlink("../../drivers/btusb", device.join("1-4:1.0/driver")).unwrap();
        // An interface has a folder of its own beside the device's.
        fs::create_dir_all(root.join("1-4:1.0")).unwrap();

        assert_eq!(usb(&root), "0a5c:219c  Bluetooth Module btusb\n");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sdio_functions_are_listed_with_their_ids() {
        let root = folder("sdio");
        let function = root.join("mmc0:0001:1");
        fs::create_dir_all(&function).unwrap();
        fs::write(function.join("vendor"), "0x02d0\n").unwrap();
        fs::write(function.join("device"), "0x4324\n").unwrap();
        fs::write(function.join("class"), "0x00\n").unwrap();

        assert_eq!(sdio(&root), "mmc0:0001:1 02d0:4324 0x00 (no driver)\n");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_charger_chips_registers_are_read_and_told() {
        let dump = "00: 30\n01: 70\n2f: 00\n30: e1\n31: 03\n";
        assert_eq!(
            pmic_registers(dump),
            "00=30 01=70 30=e1; power at the port, usable; input shut (bit 7)"
        );
        assert_eq!(pmic_registers("00: 20\n30: 61\n"), "00=20 01=- 30=61; power at the port, not usable; input open");
        let base = std::env::temp_dir().join(format!("saule-report-pmic-{}", std::process::id()));
        let chip = base.join("regmap/i2c-INT33F4:00");
        fs::create_dir_all(&chip).unwrap();
        fs::write(chip.join("registers"), dump).unwrap();
        fs::write(base.join("gpio"), " gpio-562 (                    |ACPI:Event          ) in  hi IRQ ACTIVE LOW\n gpio-1 (x) in lo\n").unwrap();
        let interrupts = "           CPU0       CPU1\n 171:          2          1  INT33FC:02   18  ACPI:Event\n";
        assert_eq!(
            charger_chip(&base, interrupts),
            "pmic i2c-INT33F4:00 00=30 01=70 30=e1; power at the port, usable; input shut (bit 7)\n\
             gpio gpio-562 ( |ACPI:Event ) in hi IRQ ACTIVE LOW\n\
             irq 171 fired 3\n"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn firmware_tables_are_copied_and_devices_listed_with_their_status() {
        let tables = folder("tables");
        fs::write(tables.join("DSDT"), b"dsdt").unwrap();
        fs::write(tables.join("SSDT2"), b"ssdt").unwrap();
        fs::write(tables.join("FACP"), b"facp").unwrap();
        let to = folder("copied").join("saule-firmware-now");
        firmware_tables(&tables, &to);
        assert_eq!(fs::read(to.join("DSDT.dat")).unwrap(), b"dsdt");
        assert_eq!(fs::read(to.join("SSDT2.dat")).unwrap(), b"ssdt");
        assert!(!to.join("FACP.dat").exists());

        let devices = folder("acpi");
        fs::create_dir_all(devices.join("INT33F4:00")).unwrap();
        fs::write(devices.join("INT33F4:00").join("status"), "15\n").unwrap();
        fs::create_dir_all(devices.join("LNXSYSTM:00")).unwrap();
        assert_eq!(acpi_devices(&devices), "INT33F4:00 15, LNXSYSTM:00 ?");
    }

    #[test]
    fn accelerometers_are_listed_with_their_readings() {
        let root = folder("iio");
        let accel = root.join("iio:device0");
        fs::create_dir_all(&accel).unwrap();
        fs::write(accel.join("name"), "bmc150_accel\n").unwrap();
        fs::write(accel.join("in_accel_x_raw"), "12\n").unwrap();
        fs::write(accel.join("in_accel_y_raw"), "-500\n").unwrap();
        fs::write(accel.join("in_accel_z_raw"), "40\n").unwrap();
        let light = root.join("iio:device1");
        fs::create_dir_all(&light).unwrap();
        fs::write(light.join("in_illuminance_raw"), "300\n").unwrap();

        assert_eq!(
            sensors(&root),
            "iio:device0 bmc150_accel: 12 -500 40 ()\n"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn fields_are_read_as_proc_writes_them() {
        let text = "processor\t: 0\nmodel name\t: Intel(R) Atom(TM) CPU N450   @ 1.66GHz\nMemTotal:        1014404 kB\n";
        assert_eq!(
            field(text, "model name"),
            "Intel(R) Atom(TM) CPU N450   @ 1.66GHz"
        );
        assert_eq!(field(text, "MemTotal"), "1014404 kB");
        assert_eq!(field(text, "flags"), "");
    }

    #[test]
    fn a_long_text_keeps_its_end_from_a_whole_line() {
        let short = "one\ntwo";
        assert_eq!(end_of(short), "one\ntwo\n");
        let long = format!("{}\nlast line\n", "x".repeat(MOST + 10));
        assert_eq!(end_of(&long), "(the end of it)\nlast line\n");
    }
}

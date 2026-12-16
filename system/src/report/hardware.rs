//! What the computer is made of, for the report: firmware tables and ACPI
//! devices, the charger chip, PCI, USB and SDIO devices, sensors, and the
//! UEFI boot entries.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::text::*;

/// Where the kernel shows the firmware's ACPI tables.
pub(super) const TABLES: &str = "/sys/firmware/acpi/tables";

/// The firmware's tables of what the machine has and how its devices are
/// switched (DSDT, SSDT1, SSDT2 …), copied into `to`, to be read with
/// `iasl -d`: where the report cannot say why something does not work
/// (the port charging, for one), these do. A few hundred kilobytes.
pub(super) fn firmware_tables(tables: &Path, to: &Path) {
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
pub(super) fn acpi_devices(root: &Path) -> String {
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
pub(super) fn charger_chip(debug: &Path, interrupts: &str) -> String {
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
pub(super) fn pmic_registers(dump: &str) -> String {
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

/// Every PCI device under `root`, a line each, in the order of their
/// addresses.
pub(super) fn pci(root: &Path) -> String {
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

/// The graphics chips under `root` (PCI display controllers), a line
/// each: their ids, their name as `ids` (pci.ids) has it, their driver,
/// and whether the bus has them powered or off (`runtime_status`: a
/// laptop's second chip is `suspended` while nothing draws on it).
pub(super) fn graphics_chips(root: &Path, ids: &str) -> String {
    let mut text = String::new();
    for (address, path) in sorted(&root.to_string_lossy()) {
        let value = |file: &str| first_line(&path.join(file).to_string_lossy()).replace("0x", "");
        if !value("class").starts_with("03") {
            continue;
        }
        let (vendor, device) = (value("vendor"), value("device"));
        let name = pci_name(ids, &vendor, &device).unwrap_or("(not in pci.ids)");
        let driver = link_name(&path.join("driver"));
        let driver = if driver.is_empty() { "(no driver)".to_string() } else { driver };
        let power = value("power/runtime_status");
        let _ = writeln!(
            text,
            "{address} {vendor}:{device} {name} | {driver} | power {power} | {}",
            interrupt(&path)
        );
    }
    text
}

/// How a PCI device at `path` is interrupted, for a driver that wants a
/// line (NVIDIA's: "Can't find an IRQ for your NVIDIA card"): the IRQ the
/// kernel gave it, its pin (`config` byte 0x3D, A to D, `none`), and how
/// much of its configuration space can be read: 4096 bytes with PCIe's
/// extended space (MMCONFIG), 256 without.
fn interrupt(path: &Path) -> String {
    let irq = first_line(&path.join("irq").to_string_lossy());
    let config = fs::read(path.join("config")).unwrap_or_default();
    let pin = match config.get(0x3D) {
        Some(0) => "none".to_string(),
        Some(n @ 1..=4) => ((b'A' + n - 1) as char).to_string(),
        Some(n) => format!("{n}"),
        None => "?".to_string(),
    };
    let space = fs::metadata(path.join("config")).map(|m| m.len()).unwrap_or(0);
    format!("irq {irq} pin {pin} config {space}")
}

/// A device's name in pci.ids: under its vendor's line, a tab in.
fn pci_name<'a>(ids: &'a str, vendor: &str, device: &str) -> Option<&'a str> {
    let mut inside = false;
    for line in ids.lines() {
        if let Some(rest) = line.strip_prefix('\t') {
            if inside && !rest.starts_with('\t') {
                if let Some(name) = rest.strip_prefix(device).and_then(|r| r.strip_prefix("  ")) {
                    return Some(name.trim());
                }
            }
        } else if !line.starts_with('#') && !line.is_empty() {
            if inside {
                return None;
            }
            inside = line.starts_with(vendor) && line[vendor.len()..].starts_with("  ");
        }
    }
    None
}

/// Every USB device under `root` (not its interfaces, nor the hubs' own
/// ports), a line each.
pub(super) fn usb(root: &Path) -> String {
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

pub(super) fn sdio(root: &Path) -> String {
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
pub(super) fn sensors(root: &Path) -> String {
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
pub(super) fn boot_entries(efi: &Path) -> String {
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
        bytes.as_chunks::<2>().0.iter().map(|c| format!("{:04X}", u16::from_le_bytes(*c))).collect::<Vec<_>>().join(",")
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
pub(super) fn load_option(option: &[u8]) -> String {
    if option.len() < 6 {
        return "(too short)".into();
    }
    let attributes = u32::from_le_bytes([option[0], option[1], option[2], option[3]]);
    let path_length = u16::from_le_bytes([option[4], option[5]]) as usize;
    let utf16 = |bytes: &[u8]| -> (String, usize) {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&u| u != 0).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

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


    fn folder(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("saule-report-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_chips_interrupt_is_said() {
        let at = folder("interrupt");
        fs::create_dir_all(&at).unwrap();
        fs::write(at.join("irq"), "0\n").unwrap();
        let mut config = vec![0u8; 256];
        config[0x3D] = 1;
        fs::write(at.join("config"), &config).unwrap();
        assert_eq!(interrupt(&at), "irq 0 pin A config 256");
        fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn graphics_chips_are_named_and_their_power_said() {
        let ids = "# pci.ids\n10de  NVIDIA Corporation\n\t1398  GM107M [GeForce GTX 845M]\n\t139b  GM107M [GeForce GTX 960M]\n\t\t1028 06e4  GeForce GTX 960M\n8086  Intel Corporation\n\t191b  HD Graphics 530\n";
        assert_eq!(pci_name(ids, "10de", "139b"), Some("GM107M [GeForce GTX 960M]"));
        assert_eq!(pci_name(ids, "8086", "191b"), Some("HD Graphics 530"));
        assert_eq!(pci_name(ids, "10de", "1e04"), None);
        assert_eq!(pci_name(ids, "1002", "6798"), None);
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
}

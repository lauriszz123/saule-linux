//! Firmware for chips the machine does not have, let go of.
//!
//! The image carries what every radio and graphics chip it knows loads
//! (scripts/fetch-wifi.sh, fetch-bluetooth.sh, fetch-graphics-firmware.sh):
//! twelve megabytes, of which a machine needs one driver's. The root is
//! in memory, so each file held there takes as much memory as it is long,
//! for as long as the machine is on. Once the drivers have found their
//! devices, the files of each driver that found none are deleted. A
//! driver that has a device keeps all of its files: it may load them
//! again (b43 each time its radio is turned on, every one of them as the
//! machine goes to sleep, to have it as it wakes).
//!
//! Every driver is in the kernel, not a module, and finds its devices as
//! the kernel starts, before init; a radio on USB a few seconds after.
//! Nothing here is taken before [`SETTLED`]. A card plugged in later
//! whose driver had nothing at the start finds no firmware until the
//! machine starts again: none of these is for a card that can be.
//!
//! What is deleted is in memory only: every start begins with all of it.

use std::fs;
use std::path::Path;
use std::time::Duration;

use crate::log;

const FIRMWARE: &str = "/lib/firmware";

/// How long after init starts the drivers' devices are taken as found.
const SETTLED: Duration = Duration::from_secs(30);

/// Each driver, and the names (in /lib/firmware; a folder ends in `/`)
/// whose files are its alone.
const OWNERS: &[(&str, &[&str])] = &[
    ("iwlwifi", &["iwlwifi-", "LICENCE.iwlwifi_firmware"]),
    ("b43", &["b43/"]),
    // Broadcom's PCIe radios, and its SDIO ones (tablets), share a folder.
    ("brcmsmac", &["brcm/bcm43xx"]),
    ("brcmfmac", &["brcm/brcmfmac"]),
    ("i915", &["i915/"]),
    // Intel's Bluetooth, on USB inside the laptop.
    ("btusb", &["intel/"]),
];

/// Let go of the firmware no driver here can use, in the background once
/// the devices are found.
pub fn let_go_of_unused() {
    crate::standing::in_background("firmware", || {
        std::thread::sleep(SETTLED);
        let (bytes, drivers) = unused(Path::new(FIRMWARE), Path::new("/sys/bus"));
        if !drivers.is_empty() {
            log::info(&format!(
                "firmware: {} MB let go of, for chips this machine lacks ({})",
                (bytes + (1 << 19)) >> 20,
                drivers.join(", ")
            ));
        }
    });
}

/// Delete in `firmware` the files of each driver in [`OWNERS`] with no
/// device under `buses`: the bytes freed, and the drivers.
fn unused(firmware: &Path, buses: &Path) -> (u64, Vec<&'static str>) {
    let mut bytes = 0;
    let mut drivers = Vec::new();
    for (driver, names) in OWNERS {
        if has_device(buses, driver) {
            continue;
        }
        let before = bytes;
        for name in *names {
            bytes += remove(firmware, name);
        }
        if bytes > before {
            drivers.push(*driver);
        }
    }
    (bytes, drivers)
}

/// Whether `driver` has a device on any bus: a link in its folder to one
/// (the folder also holds `bind`, `uevent` and the like, and a link to its
/// `module`).
fn has_device(buses: &Path, driver: &str) -> bool {
    let Ok(buses) = fs::read_dir(buses) else {
        // No /sys to ask: nothing is taken.
        return true;
    };
    buses.flatten().any(|bus| {
        fs::read_dir(bus.path().join("drivers").join(driver))
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| {
                entry.file_name() != "module"
                    && entry.file_type().is_ok_and(|kind| kind.is_symlink())
            })
    })
}

/// Delete what `name` names in `firmware`: a folder (`b43/`) whole, or
/// every file whose name starts with it, in a folder where it has one
/// (`brcm/brcmfmac`). The bytes freed.
fn remove(firmware: &Path, name: &str) -> u64 {
    if let Some(folder) = name.strip_suffix('/') {
        let folder = firmware.join(folder);
        let bytes = size_of(&folder);
        return if fs::remove_dir_all(&folder).is_ok() { bytes } else { 0 };
    }
    let (folder, name) = match name.rsplit_once('/') {
        Some((folder, name)) => (firmware.join(folder), name),
        None => (firmware.to_path_buf(), name),
    };
    let Ok(entries) = fs::read_dir(&folder) else {
        return 0;
    };
    let mut bytes = 0;
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(name) {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        if fs::remove_file(entry.path()).is_ok() {
            bytes += size;
        }
    }
    bytes
}

fn size_of(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| size_of(&entry.path()))
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_drivers_without_a_device_lose_their_files() {
        let base = std::env::temp_dir().join(format!("saule-firmware-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let firmware = base.join("firmware");
        let buses = base.join("bus");
        fs::create_dir_all(firmware.join("b43")).unwrap();
        fs::create_dir_all(firmware.join("brcm")).unwrap();
        fs::write(firmware.join("b43/ucode15.fw"), [0u8; 100]).unwrap();
        fs::write(firmware.join("brcm/bcm43xx-0.fw"), [0u8; 10]).unwrap();
        fs::write(firmware.join("brcm/brcmfmac43241b4-sdio.bin"), [0u8; 3]).unwrap();
        fs::write(firmware.join("iwlwifi-7265-17.ucode"), [0u8; 1000]).unwrap();
        fs::write(firmware.join("regulatory.db"), [0u8; 5]).unwrap();

        // b43 has the radio, and brcmfmac one on SDIO; iwlwifi only its
        // module; brcmsmac nothing.
        let b43 = buses.join("ssb/drivers/b43");
        let brcmfmac = buses.join("sdio/drivers/brcmfmac");
        fs::create_dir_all(&brcmfmac).unwrap();
        symlink("../../devices/mmc0:0001:1", brcmfmac.join("mmc0:0001:1")).unwrap();
        let iwlwifi = buses.join("pci/drivers/iwlwifi");
        fs::create_dir_all(&b43).unwrap();
        fs::create_dir_all(&iwlwifi).unwrap();
        fs::write(b43.join("uevent"), "").unwrap();
        symlink("../../devices/ssb0:0", b43.join("ssb0:0")).unwrap();
        symlink("../../../module/iwlwifi", iwlwifi.join("module")).unwrap();

        let (bytes, drivers) = unused(&firmware, &buses);
        assert_eq!(drivers, ["iwlwifi", "brcmsmac"]);
        assert_eq!(bytes, 1010);
        assert!(firmware.join("b43/ucode15.fw").exists());
        assert!(firmware.join("regulatory.db").exists());
        assert!(!firmware.join("brcm/bcm43xx-0.fw").exists());
        assert!(firmware.join("brcm/brcmfmac43241b4-sdio.bin").exists());
        assert!(!firmware.join("iwlwifi-7265-17.ucode").exists());
        let _ = fs::remove_dir_all(&base);
    }
}

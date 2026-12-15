//! Broadcom's own Wi-Fi driver (`wl`, scripts/build-wl.sh) for the chips no
//! open driver runs well: the BCM4331 of 2011–2012 Macs, the BCM4360 and
//! 4352 of 2013–2017 Macs and of PCs, and the others below. The kernel's
//! own Broadcom drivers (bcma, b43, brcmsmac) are built in, and their bus
//! takes such a chip as the machine starts without running its radio; it
//! is let go of here, and `wl` loaded, which takes it.
//!
//! Every other Broadcom chip (a netbook's BCM4313, 4312, 43224, 43225)
//! stays with the open drivers, which run it. A machine without one of
//! these chips loads nothing.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::graphics::load::{self, Modules};
use crate::log;

const BUS: &str = "/sys/bus/pci/devices";
const BROADCOM: u16 = 0x14e4;

/// The chips `wl` is given: those Debian's broadcom-sta names as having no
/// free driver, and the BCM4331, whose open driver (b43) runs it only with
/// firmware cut from this one, and then poorly.
const CHIPS: &[u16] = &[
    0x4331, 0x432a, 0x432b, 0x432d, 0x4358, 0x4359, 0x4365, 0x43a0, 0x43b1,
];

/// Whether `wl` is the driver for the chip with these PCI ids.
fn takes(vendor: u16, device: u16) -> bool {
    vendor == BROADCOM && CHIPS.contains(&device)
}

/// The chips under `bus` that `wl` is for and does not run yet: each one's
/// folder, and the driver it has now, if any.
fn waiting(bus: &Path) -> Vec<(PathBuf, Option<String>)> {
    let hex = |path: PathBuf| {
        let text = fs::read_to_string(path).unwrap_or_default();
        u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(bus).into_iter().flatten().flatten() {
        let folder = entry.path();
        let (Some(vendor), Some(device)) = (hex(folder.join("vendor")), hex(folder.join("device")))
        else {
            continue;
        };
        if !takes(vendor, device) {
            continue;
        }
        let driver = fs::read_link(folder.join("driver")).ok().and_then(|link| {
            link.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        if driver.as_deref() != Some("wl") {
            found.push((folder, driver));
        }
    }
    found.sort();
    found
}

/// Give each such chip `wl`. Never fails: a chip it can't be given stays
/// as it was, without Wi-Fi.
pub fn start() {
    let chips = waiting(Path::new(BUS));
    if chips.is_empty() {
        return;
    }
    for (folder, driver) in &chips {
        let Some(driver) = driver else { continue };
        let address = folder.file_name().unwrap_or_default().to_string_lossy();
        if let Err(error) = fs::write(folder.join("driver/unbind"), address.as_bytes()) {
            log::warn(&format!("wifi: {address} kept by {driver}: {error}"));
        }
    }
    let modules = Modules::read(
        &crate::graphics::tree()
            .join("modules")
            .join(crate::graphics::release()),
    );
    let mut done: HashSet<String> = load::loaded();
    match modules.load("wl", "", &mut done) {
        Ok(()) => log::info(&format!(
            "wifi: Broadcom's driver for {} chip(s)",
            chips.len()
        )),
        Err(error) => log::warn(&format!("wifi: Broadcom's driver did not load: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 2012 MacBook Pro's BCM4331 and a 2014 one's BCM4360 go to `wl`;
    /// a netbook's BCM4313, an Intel card and a chip `wl` runs already do
    /// not.
    #[test]
    fn only_the_chips_without_an_open_driver_are_given_wl() {
        let bus = std::env::temp_dir().join(format!("saule-broadcom-{}", std::process::id()));
        let _ = fs::remove_dir_all(&bus);
        let chip = |address: &str, vendor: &str, device: &str, driver: Option<&str>| {
            let folder = bus.join(address);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("vendor"), format!("{vendor}\n")).unwrap();
            fs::write(folder.join("device"), format!("{device}\n")).unwrap();
            if let Some(driver) = driver {
                let target = bus.join("drivers").join(driver);
                fs::create_dir_all(&target).unwrap();
                std::os::unix::fs::symlink(&target, folder.join("driver")).unwrap();
            }
        };
        chip("0000:02:00.0", "0x14e4", "0x4331", Some("bcma-pci-bridge"));
        chip("0000:03:00.0", "0x14e4", "0x43a0", None);
        chip("0000:04:00.0", "0x14e4", "0x4727", Some("bcma-pci-bridge"));
        chip("0000:05:00.0", "0x8086", "0x3165", Some("iwlwifi"));
        chip("0000:06:00.0", "0x14e4", "0x43b1", Some("wl"));

        let found: Vec<(String, Option<String>)> = waiting(&bus)
            .into_iter()
            .map(|(folder, driver)| {
                (
                    folder.file_name().unwrap().to_string_lossy().into_owned(),
                    driver,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "0000:02:00.0".to_string(),
                    Some("bcma-pci-bridge".to_string())
                ),
                ("0000:03:00.0".to_string(), None),
            ]
        );
        let _ = fs::remove_dir_all(&bus);
    }
}

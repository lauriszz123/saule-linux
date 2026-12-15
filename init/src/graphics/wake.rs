//! A laptop's second chip, off until needed, that comes back when it is.
//!
//! Some laptops' chips do not come back from being powered off whole
//! (D3cold): a Dell Inspiron 7559's GeForce, behind a Skylake PCIe port,
//! leaves the kernel waiting for it ("not ready 16383ms after resume"),
//! and whatever asked for it (GStreamer looking at each chip as Web
//! starts) waits with it. So the port above the chip is kept powered:
//! the chip itself still sleeps (D3hot), and wakes as a sleeping chip
//! does. Where it still does not wake within `STALLED`, it is kept on,
//! and the machine remembers that (`AWAKE`): from the next start on, the
//! chip is not let sleep at all.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use crate::log;

/// The chips (vendor:device) kept on, one a line: this machine's, on its
/// data disk.
pub const AWAKE: &str = "/data/system/graphics-awake";

/// How long a chip may take to wake before it is taken not to.
const STALLED: Duration = Duration::from_secs(5);

/// How often a sleeping chip is looked at.
const EVERY: Duration = Duration::from_secs(1);

/// Whether this machine keeps `id` (vendor:device) on.
pub fn kept_on(awake: &str, id: &str) -> bool {
    awake.lines().any(|line| line.trim() == id)
}

/// The PCIe port `address` hangs from, on the bus at `bus`: the folder
/// above the device's own, where it really is (`/sys/devices/…`).
pub fn port_of(bus: &Path, address: &str) -> Option<PathBuf> {
    let device = fs::canonicalize(bus.join(address)).ok()?;
    let port = device.parent()?;
    let name = port.file_name()?.to_string_lossy();
    // A device on the root bus has no port above it, only the bus.
    if name.starts_with("pci") {
        return None;
    }
    Some(port.to_path_buf())
}

/// Keep the port above `address` powered, so the chip under it sleeps
/// but is never cut off.
pub fn keep_port_powered(bus: &Path, address: &str) {
    if let Some(port) = port_of(bus, address) {
        let _ = fs::write(port.join("power/control"), "on");
    }
}

/// What a chip's runtime power status says, looked at over time: stalled
/// once it has been "resuming" (or the kernel gave up on it, "error") for
/// `STALLED`.
#[derive(Default)]
pub struct Watch {
    since: Option<Instant>,
}

impl Watch {
    pub fn stalled(&mut self, status: &str, now: Instant) -> bool {
        match status.trim() {
            "error" => true,
            "resuming" => {
                let since = *self.since.get_or_insert(now);
                now.duration_since(since) >= STALLED
            }
            _ => {
                self.since = None;
                false
            }
        }
    }
}

/// Watch the chip at `address` (`id` its vendor:device) from now on: the
/// first time it does not wake, keep it on and remember that it is to be.
pub fn watch(bus: &Path, address: &str, id: &str) {
    let status = bus.join(address).join("power/runtime_status");
    let control = bus.join(address).join("power/control");
    let id = id.to_string();
    let address = address.to_string();
    let _ = thread::Builder::new()
        .name("graphics-wake".into())
        .spawn(move || {
            let mut watch = Watch::default();
            loop {
                thread::sleep(EVERY);
                let Ok(now) = fs::read_to_string(&status) else {
                    return;
                };
                if watch.stalled(&now, Instant::now()) {
                    let _ = fs::write(&control, "on");
                    remember(Path::new(AWAKE), &id);
                    log::warn(&format!(
                        "graphics: {address} ({id}) did not wake from sleep: kept on from now on"
                    ));
                    return;
                }
            }
        });
}

/// `id` added to the chips kept on, once.
pub fn remember(file: &Path, id: &str) {
    let mut text = fs::read_to_string(file).unwrap_or_default();
    if kept_on(&text, id) {
        return;
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(id);
    text.push('\n');
    let _ = fs::write(file, text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn the_port_above_a_chip_is_found_where_it_really_is() {
        let root = std::env::temp_dir().join(format!("saule-wake-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        // The Inspiron's GeForce under its port; its own Intel chip on the
        // root bus, with no port above it.
        let devices = root.join("devices/pci0000:00");
        fs::create_dir_all(devices.join("0000:00:01.0/0000:02:00.0/power")).unwrap();
        fs::create_dir_all(devices.join("0000:00:01.0/power")).unwrap();
        fs::create_dir_all(devices.join("0000:00:02.0")).unwrap();
        let bus = root.join("bus");
        fs::create_dir_all(&bus).unwrap();
        symlink(
            devices.join("0000:00:01.0/0000:02:00.0"),
            bus.join("0000:02:00.0"),
        )
        .unwrap();
        symlink(devices.join("0000:00:02.0"), bus.join("0000:00:02.0")).unwrap();

        let port = port_of(&bus, "0000:02:00.0").unwrap();
        assert!(port.ends_with("pci0000:00/0000:00:01.0"));
        assert_eq!(port_of(&bus, "0000:00:02.0"), None);
        keep_port_powered(&bus, "0000:02:00.0");
        assert_eq!(
            fs::read_to_string(devices.join("0000:00:01.0/power/control")).unwrap(),
            "on"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_chip_that_takes_too_long_to_wake_is_stalled() {
        let start = Instant::now();
        let mut watch = Watch::default();
        assert!(!watch.stalled("suspended\n", start));
        assert!(!watch.stalled("resuming\n", start));
        assert!(!watch.stalled("resuming\n", start + Duration::from_secs(4)));
        assert!(watch.stalled("resuming\n", start + Duration::from_secs(5)));
        // Woken in time: counted again from the next wake.
        let mut woke = Watch::default();
        assert!(!woke.stalled("resuming", start));
        assert!(!woke.stalled("active", start + Duration::from_secs(2)));
        assert!(!woke.stalled("resuming", start + Duration::from_secs(6)));
        assert!(!woke.stalled("resuming", start + Duration::from_secs(10)));
        // The kernel gave up on it.
        assert!(Watch::default().stalled("error", start));
    }

    #[test]
    fn a_chip_kept_on_is_remembered_once() {
        let file = std::env::temp_dir().join(format!("saule-awake-{}", std::process::id()));
        let _ = fs::remove_file(&file);
        assert!(!kept_on(
            &fs::read_to_string(&file).unwrap_or_default(),
            "10de:139b"
        ));
        remember(&file, "10de:139b");
        remember(&file, "10de:139b");
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, "10de:139b\n");
        assert!(kept_on(&text, "10de:139b"));
        assert!(!kept_on(&text, "10de:1c03"));
        let _ = fs::remove_file(&file);
    }
}

//! Cameras: a computer's own, which a laptop has on USB, and those plugged
//! in.
//!
//! The kernel's driver for them (USB's video class) is a module, kept on
//! the disk with the graphics chips' (`graphics/`) and loaded only once
//! there is a camera, so that a computer without one has nothing of it in
//! memory. What it makes, `/dev/video*` and `/dev/media*`, is root's and
//! the group `camera`'s, which no account is in (`seat.rs`): no app sees
//! through a camera it was not allowed.

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use crate::graphics::load::{self, Modules};
use crate::log;

const BUS: &str = "/sys/bus/usb/devices";
const DRIVER: &str = "uvcvideo";

/// Whether the driver is to be had: not before the disk it is on is there
/// ([`start`]), and nothing to do once it is loaded.
#[derive(Clone, Copy, PartialEq)]
enum Stands {
    NotYet,
    Wanted,
    Done,
}

static STANDS: Mutex<Stands> = Mutex::new(Stands::NotYet);

/// The disk is there: give the cameras found already their driver, and from
/// now on those plugged in.
pub fn start() {
    if let Ok(mut stands) = STANDS.lock() {
        if *stands == Stands::NotYet {
            *stands = Stands::Wanted;
        }
    }
    if any(Path::new(BUS)) {
        load();
    }
}

/// A device came, which the kernel says is `modalias`.
pub fn came(modalias: &str) {
    if is_camera(modalias) {
        load();
    }
}

fn load() {
    let Ok(mut stands) = STANDS.lock() else {
        return;
    };
    if *stands != Stands::Wanted {
        return;
    }
    // Once, whatever comes of it: a second camera has the same driver.
    *stands = Stands::Done;
    let folder = crate::graphics::tree().join("modules").join(crate::graphics::release());
    let mut done: HashSet<String> = load::loaded();
    match Modules::read(&folder).load(DRIVER, "", &mut done) {
        Ok(()) => log::info("camera: its driver is loaded"),
        Err(error) => log::warn(&format!("camera: no driver: {error}")),
    }
}

/// Whether one of the USB devices under `bus` is a camera: its interfaces
/// say what they are.
fn any(bus: &Path) -> bool {
    fs::read_dir(bus).into_iter().flatten().flatten().any(|entry| {
        let modalias = fs::read_to_string(entry.path().join("modalias")).unwrap_or_default();
        is_camera(modalias.trim())
    })
}

/// Whether `modalias` is of an interface of USB's video class
/// (`usb:v0C45p6713d…ic0Eisc01ip00in00`), its control (`isc01`): each
/// camera has one.
fn is_camera(modalias: &str) -> bool {
    modalias.starts_with("usb:") && modalias.contains("ic0Eisc01")
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEBCAM: &str = "usb:v0C45p6713d5619dcEFdsc02dp01ic0Eisc01ip00in00";
    const KEYBOARD: &str = "usb:v046DpC31Cd6402dc00dsc00dp00ic03isc01ip01in00";

    #[test]
    fn a_camera_is_known_by_what_its_interface_says() {
        assert!(is_camera(WEBCAM));
        assert!(!is_camera(KEYBOARD));
        // Its stream's interface, which comes beside the control's.
        assert!(!is_camera("usb:v0C45p6713d5619dcEFdsc02dp01ic0Eisc02ip00in01"));
        assert!(!is_camera("pci:v00008086d0000191Bsv00001028sd000006E4bc03sc00i00"));
        assert!(!is_camera(""));
    }

    #[test]
    fn the_cameras_there_already_are_found() {
        let bus = std::env::temp_dir().join(format!("saule-camera-{}", std::process::id()));
        let _ = fs::remove_dir_all(&bus);
        let interface = |name: &str, modalias: &str| {
            fs::create_dir_all(bus.join(name)).unwrap();
            fs::write(bus.join(name).join("modalias"), format!("{modalias}\n")).unwrap();
        };
        assert!(!any(&bus));
        fs::create_dir_all(bus.join("usb1")).unwrap();
        interface("1-3:1.0", KEYBOARD);
        assert!(!any(&bus));
        interface("1-8:1.0", WEBCAM);
        assert!(any(&bus));
        let _ = fs::remove_dir_all(&bus);
    }

    #[test]
    fn nothing_is_loaded_before_its_disk_is_there() {
        came(WEBCAM);
        assert!(*STANDS.lock().unwrap() == Stands::NotYet);
    }
}

//! The screen's brightness.
//!
//! A laptop's backlight is a folder in `/sys/class/backlight` with the
//! brightness it has and the most it can have; setting it is writing a
//! number, which only root may. Where the firmware, the laptop's own
//! driver and the graphics driver each offer one, the kernel's advice is
//! to take them in that order.
//!
//! How it stands, in `display`:
//!
//!   brightness 0..100|none     the brightness chosen; none: no backlight
//!                              to set (a desktop's monitor, a virtual
//!                              machine)
//!
//! The requests:
//!
//!   brightness 0..100   the brightness chosen (Settings, Control Centre,
//!                       the keys), kept in /data/system/brightness and
//!                       had again at the next start. Nothing asked for is
//!                       dark: the lowest is the dimmest the screen can
//!                       still be read at.
//!   dim 1..100          how much of the chosen brightness the light has
//!                       for now: the window manager's dimming (left
//!                       alone, on the battery), never kept. 100: all.
//!   screen off|on       the light's power, as a tablet's power button
//!                       turns the screen off; on, it is the chosen
//!                       brightness dimmed as asked.
//!
//! What the light has is always worked out from the chosen brightness and
//! the dimming, never read back from the light: a dimming over another,
//! or the screen turned off while dimmed, can't take the dimmed light for
//! the chosen one, which went down further each time.

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use crate::files;

const FOLDER: &str = "/sys/class/backlight";
const KEPT: &str = "/data/system/brightness";

/// The least a dimming takes the light down to, in hundredths, where the
/// chosen brightness is above it: what can still be read.
const DIMMEST: u32 = 5;

pub struct Backlight {
    folder: Option<PathBuf>,
    /// The brightness chosen, in hundredths.
    chosen: Cell<u32>,
    /// How much of it the light has for now, in hundredths.
    dim: Cell<u32>,
    off: Cell<bool>,
}

pub fn start() -> Backlight {
    let folder = find(Path::new(FOLDER));
    // The one kept, or, the first time, what the light has now.
    let now = folder.as_ref().and_then(|folder| {
        let most = number(&folder.join("max_brightness"))?;
        Some(percent(number(&folder.join("brightness"))?, most))
    });
    let kept = fs::read_to_string(KEPT).ok().and_then(|text| text.trim().parse::<u32>().ok());
    let backlight = Backlight {
        folder,
        chosen: Cell::new(kept.or(now).unwrap_or(100).min(100)),
        dim: Cell::new(100),
        off: Cell::new(false),
    };
    if kept.is_some() {
        backlight.light();
    }
    backlight.say();
    backlight
}

impl Backlight {
    pub fn ask(&self, rest: &str) {
        let (Some(_), Ok(percent)) = (&self.folder, rest.trim().parse::<u32>()) else {
            return;
        };
        let percent = percent.min(100);
        if percent != self.chosen.get() {
            self.chosen.set(percent);
            // Only the page cache until the kernel writes it out: a
            // slider dragged costs no writes to the drive of its own.
            if Path::new("/data/system").is_dir() {
                let _ = fs::write(KEPT, format!("{percent}\n"));
            }
        }
        self.light();
        self.say();
    }

    /// `dim 1..100`: the window manager's dimming.
    pub fn dim(&self, rest: &str) {
        let Ok(share) = rest.trim().parse::<u32>() else {
            return;
        };
        let share = share.clamp(1, 100);
        if share != self.dim.get() {
            self.dim.set(share);
            self.light();
        }
    }

    /// The light as the chosen brightness and the dimming have it, unless
    /// the screen is off.
    fn light(&self) {
        let Some(folder) = &self.folder else {
            return;
        };
        if self.off.get() {
            return;
        }
        if let Some(most) = number(&folder.join("max_brightness")) {
            let to = lit(self.chosen.get(), self.dim.get());
            let _ = fs::write(folder.join("brightness"), raw(to, most).to_string());
        }
    }

    /// `screen off`: the backlight's power cut, as a tablet's power
    /// button does; `screen on`, lit as chosen and dimmed. Where there is no
    /// backlight (a monitor, a virtual machine) nothing is done: the
    /// window manager covers the screen in black either way, and powers
    /// the screen down where the driver can.
    ///
    /// Not every driver acts on `bl_power` (i915 only for panels with a
    /// power switch of their own; not the DSI panels of Bay Trail
    /// tablets), so the brightness is set to nothing as well.
    pub fn screen(&self, rest: &str) {
        let Some(folder) = &self.folder else {
            return;
        };
        let brightness = folder.join("brightness");
        // The framebuffer blanking levels: 0 on, 4 powered down.
        match rest.trim() {
            "off" => {
                self.off.set(true);
                let _ = fs::write(folder.join("bl_power"), "4");
                let _ = fs::write(&brightness, "0");
            }
            "on" => {
                self.off.set(false);
                let _ = fs::write(folder.join("bl_power"), "0");
                self.light();
            }
            _ => {}
        }
    }

    fn say(&self) {
        let line = match &self.folder {
            Some(_) => format!("brightness {}", self.chosen.get()),
            None => "brightness none".to_string(),
        };
        files::say("display", &[line]);
    }
}

/// The light, in hundredths, for the brightness `chosen` dimmed to `dim`
/// hundredths of it: never under `DIMMEST` by the dimming alone.
fn lit(chosen: u32, dim: u32) -> u32 {
    let dimmed = (chosen * dim.min(100) + 50) / 100;
    dimmed.max(chosen.min(DIMMEST))
}

fn number(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The backlight to set, of those in `folder`: the firmware's before the
/// laptop driver's before the graphics driver's.
fn find(folder: &Path) -> Option<PathBuf> {
    let rank = |kind: &str| match kind {
        "firmware" => 0,
        "platform" => 1,
        _ => 2,
    };
    let mut found: Vec<(u8, PathBuf)> = fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| number(&path.join("max_brightness")).is_some_and(|most| most > 0))
        .map(|path| {
            let kind = fs::read_to_string(path.join("type")).unwrap_or_default();
            (rank(kind.trim()), path)
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|(_, path)| path)
}

/// What to write for `percent` of a backlight whose most is `most`: never
/// nothing, which on many laptops is the light off.
fn raw(percent: u32, most: u32) -> u32 {
    let asked = (u64::from(percent.min(100)) * u64::from(most) + 50) / 100;
    let least = (most / 100).max(1);
    (asked as u32).clamp(least, most)
}

fn percent(is: u32, most: u32) -> u32 {
    ((u64::from(is.min(most)) * 100 + u64::from(most) / 2) / u64::from(most.max(1))) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percentage_is_a_share_of_the_most_and_never_dark() {
        assert_eq!(raw(100, 937), 937);
        assert_eq!(raw(50, 937), 469);
        assert_eq!(raw(0, 937), 9);
        assert_eq!(raw(0, 7), 1);
        assert_eq!(raw(400, 7), 7);
        assert_eq!(percent(469, 937), 50);
        assert_eq!(percent(7, 7), 100);
        assert_eq!(percent(9000, 7), 100);
    }

    #[test]
    fn the_light_is_the_chosen_brightness_dimmed_and_never_dimmed_past_reading() {
        assert_eq!(lit(62, 100), 62);
        assert_eq!(lit(62, 30), 19);
        assert_eq!(lit(62, 75), 47);
        assert_eq!(lit(62, 1), 5);
        assert_eq!(lit(3, 30), 3);
        assert_eq!(lit(0, 100), 0);
    }

    #[test]
    fn the_firmware_s_backlight_is_taken_before_the_graphics_driver_s() {
        let folder = std::env::temp_dir().join(format!("saule-backlight-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        for (name, kind) in [("intel_backlight", "raw"), ("acpi_video0", "firmware")] {
            fs::create_dir_all(folder.join(name)).unwrap();
            fs::write(folder.join(name).join("type"), format!("{kind}\n")).unwrap();
            fs::write(folder.join(name).join("max_brightness"), "100\n").unwrap();
        }
        assert_eq!(find(&folder), Some(folder.join("acpi_video0")));
        fs::remove_dir_all(folder.join("acpi_video0")).unwrap();
        assert_eq!(find(&folder), Some(folder.join("intel_backlight")));
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(find(&folder), None);
    }
}

//! The motion sensor a tablet's screen is turned by, kept alive.
//!
//! The Iconia W1-810's (a BMA222E) froze at a start on one sample, taken
//! as the tablet was moved: the same three numbers for ever after, twice
//! the Earth's pull, and the screen stayed on its side (#153). A sensor
//! works by what it feels, and it always feels the Earth: a reading that
//! does not change and is far from 1 g is a stuck chip. One that does not
//! change at all for a good while may be, or the tablet lies on a table:
//! its chip is started again too, less and less often.
//!
//! Started again is taken off its driver and given back, which resets the
//! chip; the window manager, reading it meanwhile, gets nothing once.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEVICES: &str = "/sys/bus/iio/devices";

/// How often the sensor is looked at.
const EVERY: Duration = Duration::from_secs(5);

/// How many looks in a row with one reading make a sensor stuck: where
/// the reading cannot be the Earth's pull, and where it can (a minute).
const SURE: u32 = 2;
const MAYBE: u32 = 12;

/// The longest between two starts of a sensor that may only be lying
/// still, in looks: an hour.
const LONGEST: u32 = 720;

/// The Earth's pull, in m/s².
const PULL: f64 = 9.81;

/// Watch the sensor, where there is one.
pub fn watch() {
    let Some(_) = find(Path::new(DEVICES)) else {
        return;
    };
    std::thread::spawn(|| {
        let mut stuck = Stuck::default();
        loop {
            std::thread::sleep(EVERY);
            let Some(device) = find(Path::new(DEVICES)) else {
                continue;
            };
            let Some(reading) = read(&device) else {
                continue;
            };
            if stuck.look(reading) {
                let [x, y, z] = reading.raw;
                match restart(&device) {
                    Ok(()) => eprintln!("saule-system: motion sensor stayed at {x} {y} {z}: started again"),
                    Err(e) => eprintln!("saule-system: motion sensor stayed at {x} {y} {z}, and could not be started again: {e}"),
                }
            }
        }
    });
}

/// What the sensor says along its axes, and how much a count is, in m/s².
#[derive(Clone, Copy)]
struct Reading {
    raw: [i64; 3],
    scale: f64,
}

impl Reading {
    /// Whether a machine lying still could feel this: the Earth's pull,
    /// give or take what a cheap chip is off by.
    fn possible(&self) -> bool {
        let sum: f64 = self.raw.iter().map(|&v| (v as f64 * self.scale).powi(2)).sum();
        (PULL * 0.6..PULL * 1.4).contains(&sum.sqrt())
    }
}

/// What has been read so far.
#[derive(Default)]
struct Stuck {
    last: Option<[i64; 3]>,
    same: u32,
    /// How many looks a reading that is possible is given now.
    patience: u32,
}

impl Stuck {
    /// Another look at the sensor: whether it is to be started again.
    fn look(&mut self, reading: Reading) -> bool {
        if self.last != Some(reading.raw) {
            self.last = Some(reading.raw);
            self.same = 0;
            self.patience = MAYBE;
            return false;
        }
        self.same += 1;
        let given = if reading.possible() { self.patience } else { SURE };
        if self.same < given {
            return false;
        }
        self.same = 0;
        self.patience = (self.patience * 2).min(LONGEST);
        true
    }
}

/// The folder of the first device that measures acceleration.
fn find(devices: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(devices)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("in_accel_x_raw").exists())
        .collect();
    found.sort();
    found.into_iter().next()
}

fn read(device: &Path) -> Option<Reading> {
    let number = |file: &str| fs::read_to_string(device.join(file)).ok()?.trim().parse::<f64>().ok();
    let raw = [number("in_accel_x_raw")? as i64, number("in_accel_y_raw")? as i64, number("in_accel_z_raw")? as i64];
    Some(Reading { raw, scale: number("in_accel_scale").filter(|s| *s > 0.0)? })
}

/// Take the chip off its driver and give it back.
fn restart(device: &Path) -> std::io::Result<()> {
    // The IIO device is made by the driver, under the chip's own device.
    let chip = fs::canonicalize(device)?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| std::io::Error::other("the sensor has no chip"))?;
    let name = chip
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| std::io::Error::other("the chip has no name"))?;
    let driver = fs::canonicalize(chip.join("driver"))?;
    fs::write(driver.join("unbind"), &name)?;
    std::thread::sleep(Duration::from_millis(50));
    fs::write(driver.join("bind"), &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(x: i64, y: i64, z: i64) -> Reading {
        // The BMA222E's: 2 g over 64 counts.
        Reading { raw: [x, y, z], scale: 0.306457 }
    }

    #[test]
    fn a_reading_no_tablet_at_rest_has_is_stuck_soon() {
        let mut stuck = Stuck::default();
        // The Iconia's, at the start and five minutes after.
        let looks: Vec<bool> = (0..4).map(|_| stuck.look(reading(41, 32, -39))).collect();
        assert_eq!(looks, [false, false, true, false]);
    }

    #[test]
    fn one_lying_on_a_table_is_left_alone_for_longer_each_time() {
        let mut stuck = Stuck::default();
        let started: Vec<usize> = (0..100).map(|i| (i, stuck.look(reading(0, 0, -32)))).filter(|(_, s)| *s).map(|(i, _)| i).collect();
        assert_eq!(started, [12, 36, 84]);
    }

    #[test]
    fn one_moved_is_not_stuck() {
        let mut stuck = Stuck::default();
        for i in 0..50 {
            assert!(!stuck.look(reading(41 + i % 2, 32, -39)));
        }
    }

    #[test]
    fn a_sensor_is_found_read_and_given_back_to_its_driver() {
        let root = std::env::temp_dir().join(format!("saule-motion-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let chip = root.join("chips/i2c-BMA250E:00");
        let device = chip.join("iio:device0");
        let driver = root.join("drivers/bmc150_accel_i2c");
        fs::create_dir_all(&device).unwrap();
        fs::create_dir_all(&driver).unwrap();
        fs::create_dir_all(root.join("devices")).unwrap();
        std::os::unix::fs::symlink(&driver, chip.join("driver")).unwrap();
        std::os::unix::fs::symlink(&device, root.join("devices/iio:device0")).unwrap();
        for (file, value) in [("in_accel_x_raw", "41\n"), ("in_accel_y_raw", "32\n"), ("in_accel_z_raw", "-39\n"), ("in_accel_scale", "0.306457\n")] {
            fs::write(device.join(file), value).unwrap();
        }
        let found = find(&root.join("devices")).unwrap();
        let read = read(&found).unwrap();
        assert_eq!(read.raw, [41, 32, -39]);
        assert!(!read.possible());
        restart(&found).unwrap();
        assert_eq!(fs::read_to_string(driver.join("unbind")).unwrap(), "i2c-BMA250E:00");
        assert_eq!(fs::read_to_string(driver.join("bind")).unwrap(), "i2c-BMA250E:00");
        fs::remove_dir_all(&root).unwrap();
    }
}

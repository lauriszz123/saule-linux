//! How hot the processor is, and what holds its speed back.
//!
//! A laptop's firmware can keep the processor at its slowest under load,
//! whatever the kernel's limits say: when it is hot, or when the board
//! asks (PROCHOT: a charger it doesn't trust, a battery nearly empty).
//! The Inspiron 7559 ran at 800 MHz of 3.5 GHz for two hours of a game's
//! shader building, with no limit of the system's own set. These are read
//! for the minute log (`watch.rs`) and the report, so the next such report
//! says which.
//!
//! The processor's own account is its "limit reasons" register on Intel
//! chips (`MSR_CORE_PERF_LIMIT_REASONS`, 0x64F, from Haswell on), read
//! through the kernel's `msr` driver: a bit for each thing holding it
//! back now, and the same bit 16 higher once it has since the register
//! was last cleared, which nothing here does.

use std::fs;
use std::os::unix::fs::FileExt;
use std::path::Path;

pub const THERMAL: &str = "/sys/class/thermal";
const MSR: &str = "/dev/cpu/0/msr";
const LIMIT_REASONS: u64 = 0x64F;
/// `MSR_POWER_CTL`: bit 0 lets the board slow the processor (BD PROCHOT).
const POWER_CTL: u64 = 0x1FC;

/// The limit reasons' bits, each with what it means.
const REASONS: [(u32, &str); 11] = [
    (0, "PROCHOT (the board's signal)"),
    (1, "heat"),
    (4, "residency"),
    (5, "average heat"),
    (6, "power regulator heat"),
    (7, "power regulator current"),
    (8, "other"),
    (10, "power limit 1"),
    (11, "power limit 2"),
    (12, "turbo limit"),
    (13, "turbo changes"),
];

/// The processor's temperature in °C: the package's sensor
/// (`x86_pkg_temp`), or else the hottest of the firmware's zones.
pub fn processor(thermal: &Path) -> Option<f64> {
    let zones = zones(thermal);
    let package = zones.iter().find(|(kind, _)| kind == "x86_pkg_temp");
    package
        .map(|(_, c)| *c)
        .or_else(|| zones.iter().map(|(_, c)| *c).fold(None, |most, c| Some(most.map_or(c, |m: f64| m.max(c)))))
}

/// Each thermal zone's kind and temperature (°C), in order.
pub fn zones(thermal: &Path) -> Vec<(String, f64)> {
    let mut found: Vec<_> = fs::read_dir(thermal)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("thermal_zone"))
        .filter_map(|entry| {
            let path = entry.path();
            let kind = fs::read_to_string(path.join("type")).ok()?.trim().to_string();
            let milli: f64 = fs::read_to_string(path.join("temp")).ok()?.trim().parse().ok()?;
            Some((entry.file_name().to_string_lossy().into_owned(), kind, milli / 1000.0))
        })
        .collect();
    found.sort_by_key(|(name, _, _)| name[12..].parse::<u32>().unwrap_or(u32::MAX));
    found.into_iter().map(|(_, kind, c)| (kind, c)).collect()
}

/// The limit reasons register, or `None` where it can't be read (no
/// `msr` driver, not an Intel chip, too old a one).
pub fn limit_reasons() -> Option<u64> {
    read_msr(LIMIT_REASONS)
}

/// Whether the board may slow the processor (BD PROCHOT on).
pub fn board_may_slow() -> Option<bool> {
    read_msr(POWER_CTL).map(|value| value & 1 == 1)
}

fn read_msr(index: u64) -> Option<u64> {
    let file = fs::File::open(MSR).ok()?;
    let mut bytes = [0u8; 8];
    file.read_exact_at(&mut bytes, index).ok()?;
    Some(u64::from_le_bytes(bytes))
}

/// What the bits of `value` set from `shift` on say, joined: "heat,
/// power limit 1".
pub fn reasons(value: u64, shift: u32) -> String {
    REASONS
        .iter()
        .filter(|(bit, _)| value >> (bit + shift) & 1 == 1)
        .map(|(_, said)| *said)
        .collect::<Vec<_>>()
        .join(", ")
}

/// For the report: each zone's temperature, how often the processor has
/// been slowed for heat since it started, and its own account.
pub fn report(thermal: &Path, cpus: &Path) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    for (kind, c) in zones(thermal) {
        let _ = writeln!(text, "temperature {kind} {c:.0} °C");
    }
    let throttle = cpus.join("cpu0/thermal_throttle");
    let mut counts: Vec<_> = fs::read_dir(&throttle)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let value = fs::read_to_string(entry.path()).ok()?;
            Some(format!("{} {}", entry.file_name().to_string_lossy(), value.trim()))
        })
        .collect();
    counts.sort();
    if !counts.is_empty() {
        let _ = writeln!(text, "cpu0 thermal_throttle {}", counts.join(", "));
    }
    match limit_reasons() {
        Some(value) => {
            let now = reasons(value, 0);
            let since = reasons(value, 16);
            let _ = writeln!(
                text,
                "processor held back now by: {}; since it started: {}",
                if now.is_empty() { "nothing" } else { &now },
                if since.is_empty() { "nothing" } else { &since }
            );
        }
        None => text.push_str("processor's limit reasons: can't be read here\n"),
    }
    if let Some(may) = board_may_slow() {
        let _ = writeln!(text, "the board may slow the processor (BD PROCHOT): {}", if may { "yes" } else { "no" });
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zone(at: &Path, n: u32, kind: &str, milli: u32) {
        let zone = at.join(format!("thermal_zone{n}"));
        fs::create_dir_all(&zone).unwrap();
        fs::write(zone.join("type"), format!("{kind}\n")).unwrap();
        fs::write(zone.join("temp"), format!("{milli}\n")).unwrap();
    }

    #[test]
    fn the_package_sensor_is_the_processor_s_temperature_and_else_the_hottest_zone() {
        let at = std::env::temp_dir().join(format!("saule-heat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&at);
        zone(&at, 0, "acpitz", 28000);
        zone(&at, 10, "INT3400 Thermal", 20000);
        zone(&at, 2, "acpitz", 61500);
        assert_eq!(processor(&at), Some(61.5));
        assert_eq!(zones(&at).iter().map(|(_, c)| *c).collect::<Vec<_>>(), [28.0, 61.5, 20.0]);
        zone(&at, 3, "x86_pkg_temp", 93000);
        assert_eq!(processor(&at), Some(93.0));
        assert!(report(&at, &at).contains("temperature x86_pkg_temp 93 °C\n"));
        assert_eq!(processor(&at.join("none")), None);
        let _ = fs::remove_dir_all(&at);
    }

    #[test]
    fn the_limit_reasons_are_said_now_and_since() {
        // PROCHOT and power limit 1 now; heat logged since.
        let value = 1 | 1 << 10 | 1 << 17 | 1 << 16;
        assert_eq!(reasons(value, 0), "PROCHOT (the board's signal), power limit 1");
        assert_eq!(reasons(value, 16), "PROCHOT (the board's signal), heat");
        assert_eq!(reasons(0, 0), "");
    }
}

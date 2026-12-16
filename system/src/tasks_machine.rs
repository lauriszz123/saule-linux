//! What the machine as a whole is doing, besides its processors' shares
//! and its memory: each processor's speed, the sensors' temperatures and
//! fans, the disks' and network's rates, the mounted file systems and the
//! battery. Lines of a `saule-tasks` sample (see `tasks.rs`):
//!
//!   freq  N MHZ                         a processor's speed now
//!   temp  LABEL MILLIDEGREES            a temperature sensor
//!   fan   LABEL RPM                     a fan
//!   disk  NAME READ WRITE               bytes a second, a whole disk
//!   net   NAME IN OUT INTOTAL OUTTOTAL  bytes a second and since start
//!   mount PATH TYPE TOTAL USED          a file system, in kB
//!   bat   PERCENT STATUS DECIWATTS MINUTES   -1 for what is not said
//!   up    SECONDS                       since the machine started

use std::collections::HashMap;
use std::fs;

/// Counters kept between samples, for rates.
#[derive(Default)]
pub struct Machine {
    disks: HashMap<String, (u64, u64)>,
    nets: HashMap<String, (u64, u64)>,
}

impl Machine {
    /// The lines for one sample, `elapsed` seconds after the last.
    pub fn lines(&mut self, elapsed: f64, text: &mut String) {
        speeds(text);
        sensors(text);
        self.disks(elapsed, text);
        self.nets(elapsed, text);
        mounts(text);
        battery(text);
        if let Some(up) = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|u| u.split_whitespace().next().and_then(|s| s.parse::<f64>().ok()))
        {
            text.push_str(&format!("up\t{}\n", up as u64));
        }
    }

    fn disks(&mut self, elapsed: f64, text: &mut String) {
        let stats = fs::read_to_string("/proc/diskstats").unwrap_or_default();
        let mut now = HashMap::new();
        for line in stats.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            let Some(name) = f.get(2) else { continue };
            if !whole_disk(name) {
                continue;
            }
            // Sectors read (5) and written (9), each 512 bytes.
            let sectors = |at: usize| f.get(at).and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
            let (read, written) = (sectors(5) * 512, sectors(9) * 512);
            let (read_before, written_before) = self.disks.get(*name).copied().unwrap_or((read, written));
            text.push_str(&format!(
                "disk\t{name}\t{}\t{}\n",
                rate(read, read_before, elapsed),
                rate(written, written_before, elapsed)
            ));
            now.insert(name.to_string(), (read, written));
        }
        self.disks = now;
    }

    fn nets(&mut self, elapsed: f64, text: &mut String) {
        let dev = fs::read_to_string("/proc/net/dev").unwrap_or_default();
        let mut now = HashMap::new();
        for line in dev.lines().skip(2) {
            let Some((name, rest)) = line.split_once(':') else { continue };
            let name = name.trim();
            if name == "lo" || name.is_empty() {
                continue;
            }
            let f: Vec<u64> = rest.split_whitespace().filter_map(|w| w.parse().ok()).collect();
            let (got, sent) = (f.first().copied().unwrap_or(0), f.get(8).copied().unwrap_or(0));
            let (got_before, sent_before) = self.nets.get(name).copied().unwrap_or((got, sent));
            text.push_str(&format!(
                "net\t{name}\t{}\t{}\t{got}\t{sent}\n",
                rate(got, got_before, elapsed),
                rate(sent, sent_before, elapsed)
            ));
            now.insert(name.to_string(), (got, sent));
        }
        self.nets = now;
    }
}

/// Bytes a second between two readings of a counter.
fn rate(now: u64, before: u64, elapsed: f64) -> u64 {
    (now.saturating_sub(before) as f64 / elapsed.max(0.001)) as u64
}

/// A disk itself, not a part of one or a stand-in for one.
fn whole_disk(name: &str) -> bool {
    !(name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram"))
        && fs::metadata(format!("/sys/block/{name}")).is_ok()
}

fn number(path: &str) -> Option<i64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Each processor's speed now, where the kernel says it.
fn speeds(text: &mut String) {
    for n in 0..512 {
        let base = format!("/sys/devices/system/cpu/cpu{n}");
        if fs::metadata(&base).is_err() {
            break;
        }
        if let Some(khz) = number(&format!("{base}/cpufreq/scaling_cur_freq")) {
            text.push_str(&format!("freq\t{n}\t{}\n", khz / 1000));
        }
    }
}

/// The temperatures and fans the sensors read, named as the driver and
/// the sensor are: "coretemp Package id 0", "acpitz".
fn sensors(text: &mut String) {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else { return };
    let mut found: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let driver = fs::read_to_string(dir.join("name")).unwrap_or_default().trim().to_string();
        for (kind, prefix, suffix) in [("temp", "temp", "_input"), ("fan", "fan", "_input")] {
            for i in 1..32 {
                let input = dir.join(format!("{prefix}{i}{suffix}"));
                let Some(value) = number(&input.to_string_lossy()) else { continue };
                let label = fs::read_to_string(dir.join(format!("{prefix}{i}_label")))
                    .map(|l| l.trim().to_string())
                    .unwrap_or_default();
                let name = if label.is_empty() { driver.clone() } else { format!("{driver} {label}") };
                found.push(format!("{kind}\t{}\t{value}\n", clean(&name)));
            }
        }
    }
    found.sort();
    for line in found {
        text.push_str(&line);
    }
}

/// The file systems on disks, and how full each is.
fn mounts(text: &mut String) {
    const KINDS: [&str; 9] = ["ext4", "ext3", "ext2", "btrfs", "xfs", "vfat", "exfat", "ntfs3", "f2fs"];
    let table = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut seen = Vec::new();
    for line in table.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (Some(device), Some(path), Some(kind)) = (f.first(), f.get(1), f.get(2)) else { continue };
        if !KINDS.contains(kind) || seen.contains(device) {
            continue;
        }
        seen.push(*device);
        let path = path.replace("\\040", " ");
        let Ok(c) = std::ffi::CString::new(path.clone()) else { continue };
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            continue;
        }
        let unit = s.f_frsize as u64 / 1024;
        let total = s.f_blocks as u64 * unit;
        let used = total.saturating_sub(s.f_bfree as u64 * unit);
        text.push_str(&format!("mount\t{}\t{kind}\t{total}\t{used}\n", clean(&path)));
    }
}

/// The battery, where there is one: how full, whether it charges, how
/// much power is going in or out, and how long until it is empty or full.
fn battery(text: &mut String) {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else { return };
    for entry in entries.flatten() {
        let dir = entry.path().to_string_lossy().into_owned();
        if fs::read_to_string(format!("{dir}/type")).unwrap_or_default().trim() != "Battery" {
            continue;
        }
        // A controller's or a mouse's battery is not the computer's.
        if fs::read_to_string(format!("{dir}/scope")).unwrap_or_default().trim() == "Device" {
            continue;
        }
        let percent = number(&format!("{dir}/capacity")).unwrap_or(-1);
        let status = fs::read_to_string(format!("{dir}/status")).unwrap_or_default().trim().to_string();
        // Power in µW, or worked out from µA and µV.
        let power = number(&format!("{dir}/power_now")).or_else(|| {
            let amps = number(&format!("{dir}/current_now"))?;
            let volts = number(&format!("{dir}/voltage_now"))?;
            Some(amps * volts / 1_000_000)
        });
        let energy = number(&format!("{dir}/energy_now"));
        let full = number(&format!("{dir}/energy_full"));
        let minutes = match (power, energy, full) {
            (Some(p), Some(e), _) if p > 0 && status == "Discharging" => e * 60 / p,
            (Some(p), Some(e), Some(f)) if p > 0 && status == "Charging" => (f - e).max(0) * 60 / p,
            _ => -1,
        };
        let deciwatts = power.map_or(-1, |p| p / 100_000);
        text.push_str(&format!("bat\t{percent}\t{}\t{deciwatts}\t{minutes}\n", clean(&status)));
        return;
    }
}

fn clean(text: &str) -> String {
    text.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_is_bytes_a_second() {
        assert_eq!(rate(3000, 1000, 2.0), 1000);
        assert_eq!(rate(1000, 3000, 2.0), 0);
    }

    #[test]
    fn stand_ins_for_disks_are_left_out() {
        assert!(!whole_disk("loop0"));
        assert!(!whole_disk("zram0"));
        assert!(!whole_disk("ram1"));
    }
}

//! What the machine does over time, for a report (`report.rs`): what
//! drains the battery and what makes it slow show over minutes and hours,
//! not in the five seconds a report watches.
//!
//!   /data/system/saule-power.log   a line a minute, kept across starts
//!                                  (the newest few days): the battery and
//!                                  what it was spent on (the screen, the
//!                                  processor and its speed, what woke it,
//!                                  the busiest programs), memory, how
//!                                  long things waited (pressure), and
//!                                  each time the machine slept
//!   /run/saule/spikes.log          each time the processor was busy (half
//!                                  of all cores or more, or one core
//!                                  nearly all of it) or waiting for a
//!                                  disk, the threads that were busy then;
//!                                  and each minute a program took more
//!                                  than half a core over (`HOT`), its
//!                                  threads, which on many cores is busy
//!                                  without either
//!
//! Every two seconds it reads `/proc/stat` and nothing else, unless the
//! last two seconds were busy: then the threads are looked at, and again
//! two seconds later, for which of them it was. Once a minute the rest is
//! read. A program that watches for what drains a battery must not drain
//! it.
//!
//!   2026-12-08 01:05 battery 25% discharging 1968 mA 3.52 V 6.9 W;
//!     screen on 75%; processor 12% busy, disks 1%, 640 MHz, 54 °C; memory 420 MB
//!     available, swap 181 MB; pressure cpu 3.1% memory 0.5% io 1.2%;
//!     wakeups 812/s: GDIX1001:00 300, i915 200, LOC 150; busiest:
//!     session 7.1%, saule-wayland 3.2%; usb 3

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::report::{busy_now, threads, Thread};

pub const HISTORY: &str = "/data/system/saule-power.log";
pub const SPIKES: &str = "/run/saule/spikes.log";

/// How often `/proc/stat` is read, and how many of those make a line.
const EVERY: Duration = Duration::from_secs(2);
const LINE_EVERY: u32 = 30;

/// Busy enough to look at which threads: a share of all cores, of any
/// one core (a single thread kept busy, on four cores a quarter of all of
/// them: the commonest slowdown), and of time waiting for a disk.
const BUSY: f64 = 50.0;
const ONE_CORE: f64 = 90.0;
const WAITING: f64 = 25.0;

/// A program this busy over a minute (a share of one core) has its
/// threads looked at: a video spread over a few threads takes a core
/// and more of eight without any of them filling one.
const HOT: f64 = 50.0;

/// How large the files may grow before their older half goes.
const HISTORY_MOST: u64 = 600 * 1024;
const SPIKES_MOST: u64 = 160 * 1024;

/// A gap in the clock this much longer than `EVERY`: the machine slept.
const SLEPT: u64 = 30;

pub fn start() {
    std::thread::spawn(run);
}

fn run() {
    let mut stat = read("/proc/stat");
    let mut minute_stat = stat.clone();
    let mut minute_irqs = interrupts(&read("/proc/interrupts"));
    let mut minute_procs = processes(Path::new("/proc"));
    let mut speeds: Vec<f64> = Vec::new();
    // The hottest the processor was over the minute, and what held it
    // back at any of its ticks (`heat.rs`).
    let mut hottest_c: Option<f64> = None;
    let mut held: u64 = 0;
    let mut ticks = 0;
    let mut wall = now();
    let mut up = crate::sleep::up();
    let mut battery_before = battery(Path::new(SUPPLIES));
    let mut looking: Option<(HashMap<u32, Thread>, String)> = None;
    append(HISTORY, HISTORY_MOST, &format!("{} started", clock(wall, true)));
    loop {
        std::thread::sleep(EVERY);
        let then = now();
        let stat_now = read("/proc/stat");

        // By the clock that runs on through a sleep and that nobody sets:
        // the network's time coming in after a start is no sleep.
        let up_now = crate::sleep::up();
        if up_now.saturating_sub(up).as_secs() > SLEPT {
            // Asleep: what the battery did meanwhile.
            let after = battery(Path::new(SUPPLIES));
            append(
                HISTORY,
                HISTORY_MOST,
                &format!(
                    "{} slept since {}: battery {} → {}",
                    clock(then, true),
                    clock(wall, true),
                    percent(&battery_before),
                    percent(&after)
                ),
            );
            looking = None;
        }
        wall = then;
        up = up_now;

        // The threads busy in the two seconds after a busy two.
        if let Some((before, stat_before)) = looking.take() {
            let after = threads(Path::new("/proc"));
            let text = busy_now(&before, &after, &stat_before, &stat_now, EVERY.as_secs_f64());
            let mut entry = String::new();
            for (i, line) in text.lines().enumerate() {
                if i >= 7 {
                    break;
                }
                let _ = writeln!(entry, "  {line}");
            }
            append(SPIKES, SPIKES_MOST, entry.trim_end());
        }
        let (busy, waiting) = shares(&stat, &stat_now);
        let core = busiest_core(&stat, &stat_now);
        if busy >= BUSY || waiting >= WAITING || core >= ONE_CORE {
            append(
                SPIKES,
                SPIKES_MOST,
                &format!(
                    "{} busy {busy:.0}% of all cores (the busiest {core:.0}%), waiting for disks {waiting:.0}%{}; the next {} s:",
                    clock(then, false),
                    pressure_now(),
                    EVERY.as_secs()
                ),
            );
            looking = Some((threads(Path::new("/proc")), stat_now.clone()));
        }
        stat = stat_now;

        if let Some(speed) = speed(Path::new(CPUS)) {
            speeds.push(speed);
        }
        if let Some(c) = crate::heat::processor(Path::new(crate::heat::THERMAL)) {
            hottest_c = Some(hottest_c.map_or(c, |most| most.max(c)));
        }
        held |= crate::heat::limit_reasons().unwrap_or(0) & 0xFFFF;
        ticks += 1;
        if ticks < LINE_EVERY {
            continue;
        }
        ticks = 0;

        let irqs = interrupts(&read("/proc/interrupts"));
        let procs = processes(Path::new("/proc"));
        let battery_now = battery(Path::new(SUPPLIES));
        let seconds = EVERY.as_secs_f64() * f64::from(LINE_EVERY);
        let line = minute(&Minute {
            at: then,
            battery: &battery_now,
            charger: &charger(Path::new(SUPPLIES)),
            screen: &screen(Path::new(BACKLIGHT)),
            stat: shares(&minute_stat, &stat),
            speed: average(&speeds),
            heat: hottest_c,
            held,
            memory: &read("/proc/meminfo"),
            pressure: &pressure(),
            wakeups: &wakeups(&minute_irqs, &irqs, seconds),
            busiest: &busiest(&minute_procs, &procs, seconds),
            usb: usb(Path::new("/sys/bus/usb/devices")),
        });
        append(HISTORY, HISTORY_MOST, &line);
        if looking.is_none() {
            if let Some((share, name)) = hottest(&minute_procs, &procs, seconds) {
                if share >= HOT {
                    append(
                        SPIKES,
                        SPIKES_MOST,
                        &format!(
                            "{} {name} took {share:.0}% of a core over the minute; the next {} s:",
                            clock(then, false),
                            EVERY.as_secs()
                        ),
                    );
                    looking = Some((threads(Path::new("/proc")), stat.clone()));
                }
            }
        }
        minute_stat = stat.clone();
        minute_irqs = irqs;
        minute_procs = procs;
        battery_before = battery_now;
        speeds.clear();
        hottest_c = None;
        held = 0;
    }
}

const SUPPLIES: &str = "/sys/class/power_supply";
const BACKLIGHT: &str = "/sys/class/backlight";
const CPUS: &str = "/sys/devices/system/cpu";

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `seconds` as the local time: "2026-12-08 01:05" with `day`, else
/// "01:05:12" (the spikes are of one start, in the same day mostly).
pub fn clock(seconds: u64, day: bool) -> String {
    // A C time is 64 bits on x86_64, in musl and glibc alike.
    let time = seconds as i64;
    // SAFETY: `localtime_r` fills the `tm` given; both are this thread's.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&time, &mut tm);
        tm
    };
    if day {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min
        )
    } else {
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

/// The share of all cores busy, and waiting for disks, between two
/// `/proc/stat`s, in percent.
fn shares(before: &str, after: &str) -> (f64, f64) {
    let ticks = |stat: &str| -> Vec<u64> {
        stat.lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    let (a, b) = (ticks(before), ticks(after));
    if a.len() < 8 || b.len() < 8 {
        return (0.0, 0.0);
    }
    let d: Vec<u64> = b.iter().zip(&a).map(|(b, a)| b.saturating_sub(*a)).collect();
    let total = d.iter().take(8).sum::<u64>();
    if total == 0 {
        return (0.0, 0.0);
    }
    let share = |n: u64| n as f64 / total as f64 * 100.0;
    let idle = d[3] + d[4];
    (share(total - idle), share(d[4]))
}

/// How busy the busiest core was between two `/proc/stat`s, in percent.
fn busiest_core(before: &str, after: &str) -> f64 {
    let cores = |stat: &str| -> HashMap<String, String> {
        stat.lines()
            .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
            .filter_map(|l| l.split_once(' ').map(|(name, _)| (name.to_string(), l.to_string())))
            .collect()
    };
    let (a, b) = (cores(before), cores(after));
    b.iter()
        .filter_map(|(name, line)| a.get(name).map(|was| shares(was, line).0))
        .fold(0.0, f64::max)
}

/// The battery: its fields, by name.
pub fn battery(supplies: &Path) -> HashMap<String, String> {
    supply_of(supplies, "Battery", &["capacity", "status", "current_now", "voltage_now", "power_now"])
}

/// A charger that is plugged in, by its fields: one taking power first;
/// else one with power at its port that it is not taking (AXP288's
/// health "Dead": VBUS there but not valid), so that a charger that does
/// not charge is seen in the history.
fn charger(supplies: &Path) -> Option<HashMap<String, String>> {
    let mut refused = None;
    for (_, path) in folders(supplies) {
        let kind = first_line(&path.join("type"));
        if kind == "Battery" {
            continue;
        }
        let mut fields = fields_of(&path, &["input_current_limit", "health", "online"]);
        fields.insert("kind".into(), kind);
        if fields.get("online").map(String::as_str) == Some("1") {
            return Some(fields);
        }
        let health = fields.get("health").map(String::as_str).unwrap_or("");
        if refused.is_none() && !health.is_empty() && health != "Unknown" && health != "Good" {
            refused = Some(fields);
        }
    }
    refused
}

/// "; charger USB 2000 mA", or for one not taking power
/// "; charger USB not taking power (Dead)".
fn charger_said(charger: &HashMap<String, String>) -> String {
    let kind = charger.get("kind").map(String::as_str).unwrap_or("?");
    if charger.get("online").map(String::as_str) != Some("1") {
        let health = charger.get("health").map(String::as_str).unwrap_or("?");
        return format!("; charger {kind} not taking power ({health})");
    }
    let limit = charger
        .get("input_current_limit")
        .and_then(|v| v.parse::<u64>().ok())
        .map(|ua| format!(" {} mA", ua / 1000))
        .unwrap_or_default();
    format!("; charger {kind}{limit}")
}

fn supply_of(supplies: &Path, kind: &str, names: &[&str]) -> HashMap<String, String> {
    for (_, path) in folders(supplies) {
        // A controller's or a mouse's battery (`scope` "Device") is not
        // the computer's.
        if first_line(&path.join("type")) == kind && first_line(&path.join("scope")) != "Device" {
            return fields_of(&path, names);
        }
    }
    HashMap::new()
}

fn fields_of(path: &Path, names: &[&str]) -> HashMap<String, String> {
    names
        .iter()
        .map(|name| (name.to_string(), first_line(&path.join(name))))
        .filter(|(_, value)| !value.is_empty())
        .collect()
}

fn percent(battery: &HashMap<String, String>) -> String {
    battery
        .get("capacity")
        .map(|c| format!("{c}%"))
        .unwrap_or_else(|| "?".into())
}

/// "25% discharging 1968 mA 3.52 V 6.9 W": what is known of it.
fn battery_said(battery: &HashMap<String, String>) -> String {
    if battery.is_empty() {
        return "none".into();
    }
    let number = |name: &str| battery.get(name).and_then(|v| v.parse::<f64>().ok());
    let mut said = vec![percent(battery)];
    if let Some(status) = battery.get("status") {
        said.push(status.to_lowercase());
    }
    let amps = number("current_now").map(|ua| ua.abs() / 1e6);
    let volts = number("voltage_now").map(|uv| uv / 1e6);
    if let Some(a) = amps {
        said.push(format!("{:.0} mA", a * 1000.0));
    }
    if let Some(v) = volts {
        said.push(format!("{v:.2} V"));
    }
    let watts = number("power_now")
        .map(|uw| uw.abs() / 1e6)
        .or_else(|| amps.zip(volts).map(|(a, v)| a * v));
    if let Some(w) = watts {
        said.push(format!("{w:.1} W"));
    }
    said.join(" ")
}

/// "on 75%", "off": the first backlight's.
fn screen(backlights: &Path) -> String {
    let Some((_, path)) = folders(backlights).into_iter().next() else {
        return "?".into();
    };
    let number = |name: &str| first_line(&path.join(name)).parse::<f64>().ok();
    let on = first_line(&path.join("bl_power")) != "4";
    match (number("brightness"), number("max_brightness")) {
        (Some(b), Some(most)) if on && b > 0.0 && most > 0.0 => {
            format!("on {:.0}%", b / most * 100.0)
        }
        _ => "off".into(),
    }
}

/// The processors' speed now, in MHz, on average.
fn speed(cpus: &Path) -> Option<f64> {
    let speeds: Vec<f64> = folders(cpus)
        .into_iter()
        .filter(|(name, _)| name.starts_with("cpu") && name[3..].chars().all(|c| c.is_ascii_digit()))
        .filter_map(|(_, path)| first_line(&path.join("cpufreq/scaling_cur_freq")).parse::<f64>().ok())
        .collect();
    (!speeds.is_empty()).then(|| average(&speeds) / 1000.0)
}

fn average(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

/// Each interrupt's count, summed over the cores, by its name: the
/// device's (the last word of its line), or the line's own for the
/// kernel's ("LOC", "RES").
fn interrupts(text: &str) -> HashMap<String, u64> {
    let mut counts = HashMap::new();
    for line in text.lines().skip(1) {
        let Some((label, rest)) = line.split_once(':') else {
            continue;
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        let numbers: Vec<u64> = words.iter().map_while(|w| w.parse::<u64>().ok()).collect();
        let named = &words[numbers.len()..];
        let label = label.trim();
        let name = if label.chars().all(|c| c.is_ascii_digit()) {
            named.last().map(|s| s.to_string()).unwrap_or_else(|| label.to_string())
        } else {
            label.to_string()
        };
        *counts.entry(name).or_insert(0) += numbers.iter().sum::<u64>();
    }
    counts
}

/// "812/s: GDIX1001:00 300, i915 200, LOC 150": what woke the processor,
/// a second on average, the most first.
fn wakeups(before: &HashMap<String, u64>, after: &HashMap<String, u64>, seconds: f64) -> String {
    let mut rows: Vec<(u64, &String)> = after
        .iter()
        .map(|(name, n)| (n.saturating_sub(*before.get(name).unwrap_or(&0)), name))
        .filter(|(n, _)| *n > 0)
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let total: u64 = rows.iter().map(|(n, _)| n).sum();
    let rate = |n: u64| (n as f64 / seconds).round() as u64;
    let top: Vec<String> = rows.iter().take(4).map(|(n, name)| format!("{name} {}", rate(*n))).collect();
    format!("{}/s: {}", rate(total), top.join(", "))
}

/// Each process's processor time (utime + stime, hundredths of a second)
/// and what it is called, by its number.
fn processes(proc: &Path) -> HashMap<u32, (u64, String)> {
    let mut all = HashMap::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let stat = fs::read_to_string(entry.path().join("stat")).unwrap_or_default();
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let number = |i: usize| rest.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
        let time = number(11) + number(12);
        let comm = stat.find('(').map(|open| &stat[open + 1..close]).unwrap_or("?");
        let cmdline = fs::read(entry.path().join("cmdline")).unwrap_or_default();
        all.insert(pid, (time, name_of(&cmdline, comm)));
    }
    all
}

/// What a program is called in a line: a Saule program by what it runs
/// ("/bin/saule run /bin/apps/web" is "web"), another by its file's
/// name, the kernel's own threads by theirs in brackets.
fn name_of(cmdline: &[u8], comm: &str) -> String {
    let args: Vec<String> = cmdline
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
    match args.as_slice() {
        [] => format!("[{comm}]"),
        [first, run, what, ..] if base(first) == "saule" && run == "run" => base(what),
        [first, ..] => base(first),
    }
}

/// "session 7.1%, saule-wayland 3.2%": the busiest programs over the
/// minute, each's share of one core.
fn busiest(before: &HashMap<u32, (u64, String)>, after: &HashMap<u32, (u64, String)>, seconds: f64) -> String {
    let mut rows: Vec<(u64, &String)> = after
        .iter()
        .map(|(pid, (time, name))| (time.saturating_sub(before.get(pid).map(|b| b.0).unwrap_or(0)), name))
        .filter(|(t, _)| *t > 0)
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    let share = |t: u64| t as f64 / (seconds * 100.0) * 100.0;
    let top: Vec<String> = rows
        .iter()
        .take(4)
        .map(|(t, name)| format!("{name} {:.1}%", share(*t)))
        .collect();
    if top.is_empty() {
        "nothing".into()
    } else {
        top.join(", ")
    }
}

/// The busiest program between two looks, and its share of one core.
fn hottest(before: &HashMap<u32, (u64, String)>, after: &HashMap<u32, (u64, String)>, seconds: f64) -> Option<(f64, String)> {
    after
        .iter()
        .map(|(pid, (time, name))| (time.saturating_sub(before.get(pid).map(|b| b.0).unwrap_or(0)), name))
        .max_by_key(|(t, _)| *t)
        .map(|(t, name)| (t as f64 / (seconds * 100.0) * 100.0, name.clone()))
}

/// How much of the last minute something waited for the processor, for
/// memory and for disks (`/proc/pressure`, where the kernel has it).
fn pressure() -> String {
    pressure_from(Path::new("/proc/pressure"), "avg60")
}

/// The same over the last ten seconds, for a spike: " (pressure ...)".
fn pressure_now() -> String {
    let said = pressure_from(Path::new("/proc/pressure"), "avg10");
    if said.is_empty() {
        said
    } else {
        format!(" (pressure {said})")
    }
}

fn pressure_from(folder: &Path, field: &str) -> String {
    let mut said = Vec::new();
    for name in ["cpu", "memory", "io"] {
        let text = read(&folder.join(name).to_string_lossy());
        let some = text.lines().find(|l| l.starts_with("some")).unwrap_or("");
        let value = some
            .split_whitespace()
            .find_map(|w| w.strip_prefix(&format!("{field}=")))
            .and_then(|v| v.parse::<f64>().ok());
        if let Some(v) = value {
            said.push(format!("{name} {v:.1}%"));
        }
    }
    said.join(" ")
}

/// How many USB devices are plugged in (hubs on the board not counted).
fn usb(devices: &Path) -> usize {
    folders(devices)
        .into_iter()
        .filter(|(name, path)| !name.contains(':') && !name.starts_with("usb") && path.join("idVendor").exists())
        .count()
}

struct Minute<'a> {
    at: u64,
    battery: &'a HashMap<String, String>,
    charger: &'a Option<HashMap<String, String>>,
    screen: &'a str,
    stat: (f64, f64),
    speed: f64,
    heat: Option<f64>,
    held: u64,
    memory: &'a str,
    pressure: &'a str,
    wakeups: &'a str,
    busiest: &'a str,
    usb: usize,
}

fn minute(m: &Minute) -> String {
    let mut line = format!("{} battery {}", clock(m.at, true), battery_said(m.battery));
    if let Some(charger) = m.charger {
        line.push_str(&charger_said(charger));
    }
    let _ = write!(line, "; screen {}", m.screen);
    let _ = write!(line, "; processor {:.0}% busy, disks {:.0}%", m.stat.0, m.stat.1);
    if m.speed > 0.0 {
        let _ = write!(line, ", {:.0} MHz", m.speed);
    }
    if let Some(c) = m.heat {
        let _ = write!(line, ", {c:.0} °C");
    }
    let held = crate::heat::reasons(m.held, 0);
    if !held.is_empty() {
        let _ = write!(line, ", held back by {held}");
    }
    let kb = |name: &str| -> Option<u64> {
        m.memory
            .lines()
            .find(|l| l.starts_with(&format!("{name}:")))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
    };
    if let Some(available) = kb("MemAvailable") {
        let _ = write!(line, "; memory {} MB available", available / 1024);
        if let (Some(total), Some(free)) = (kb("SwapTotal"), kb("SwapFree")) {
            let _ = write!(line, ", swap {} MB", total.saturating_sub(free) / 1024);
        }
    }
    if !m.pressure.is_empty() {
        let _ = write!(line, "; pressure {}", m.pressure);
    }
    let _ = write!(line, "; wakeups {}; busiest: {}; usb {}", m.wakeups, m.busiest, m.usb);
    line
}

/// `line` at the end of the file at `path`; the older half let go of
/// once it is larger than `most`.
pub fn append(path: &str, most: u64, line: &str) {
    // Its folder: /data/system is only there once the system is installed
    // (running from memory, it is in memory too, for this start).
    if let Some(folder) = Path::new(path).parent() {
        let _ = fs::create_dir_all(folder);
    }
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size > most {
        let text = fs::read_to_string(path).unwrap_or_default();
        let half = text.len() / 2;
        let from = text[half..].find('\n').map(|i| half + i + 1).unwrap_or(text.len());
        let _ = fs::write(path, &text[from..]);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

fn folders(path: &Path) -> Vec<(String, std::path::PathBuf)> {
    let mut all: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .collect();
    all.sort();
    all
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn first_line(path: &Path) -> String {
    read(&path.to_string_lossy()).lines().next().unwrap_or("").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_and_waiting_are_shares_of_all_cores() {
        let before = "cpu 100 0 100 700 100 0 0 0 0 0\ncpu0 1";
        let after = "cpu 200 0 200 900 200 0 0 0 0 0\ncpu0 1";
        let (busy, waiting) = shares(before, after);
        assert_eq!((busy.round(), waiting.round()), (40.0, 20.0));
    }

    #[test]
    fn the_busiest_core_is_found_among_them() {
        let before = "cpu 0 0 0 0 0 0 0 0\ncpu0 0 0 0 100 0 0 0 0\ncpu1 0 0 0 100 0 0 0 0\n";
        let after = "cpu 0 0 0 0 0 0 0 0\ncpu0 95 0 0 105 0 0 0 0\ncpu1 10 0 0 190 0 0 0 0\n";
        assert_eq!(busiest_core(before, after).round(), 95.0);
    }

    #[test]
    fn interrupts_are_named_by_device_and_summed_over_cores() {
        let text = "           CPU0       CPU1\n \
                    113:        10         5  IR-IO-APIC  113-fasteoi   GDIX1001:00\n \
                    LOC:       100       200   Local timer interrupts\n";
        let counts = interrupts(text);
        assert_eq!(counts.get("GDIX1001:00"), Some(&15));
        assert_eq!(counts.get("LOC"), Some(&300));
        let later: HashMap<String, u64> =
            [("GDIX1001:00".to_string(), 615), ("LOC".to_string(), 420)].into();
        assert_eq!(wakeups(&counts, &later, 60.0), "12/s: GDIX1001:00 10, LOC 2");
    }

    #[test]
    fn programs_are_named_by_what_they_run() {
        assert_eq!(name_of(b"/bin/saule\0run\0/run/saule/apps/task-manager\0", "saule"), "task-manager");
        assert_eq!(name_of(b"/bin/saule-wayland\0", "saule-wayland"), "saule-wayland");
        assert_eq!(name_of(b"", "kswapd0"), "[kswapd0]");
    }

    #[test]
    fn the_battery_is_said_with_its_power() {
        let battery: HashMap<String, String> = [
            ("capacity", "25"),
            ("status", "Discharging"),
            ("current_now", "-1968000"),
            ("voltage_now", "3520000"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(battery_said(&battery), "25% discharging 1968 mA 3.52 V 6.9 W");
    }

    #[test]
    fn a_controller_s_battery_is_not_the_computer_s() {
        let dir = std::env::temp_dir().join(format!("saule-watch-pad-{}", std::process::id()));
        // Listed first: an Apple mouse's ("AppleMouse...") sorts before BAT0.
        for (name, scope, capacity) in [("AppleMouse-battery", "Device", "15"), ("BAT0", "System", "90")] {
            fs::create_dir_all(dir.join(name)).unwrap();
            fs::write(dir.join(name).join("type"), "Battery\n").unwrap();
            fs::write(dir.join(name).join("scope"), format!("{scope}\n")).unwrap();
            fs::write(dir.join(name).join("capacity"), format!("{capacity}\n")).unwrap();
        }
        assert_eq!(battery(&dir).get("capacity").map(String::as_str), Some("90"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_charger_not_taking_power_is_said_so() {
        let dir = std::env::temp_dir().join(format!("saule-watch-charger-{}", std::process::id()));
        let put = |name: &str, fields: &[(&str, &str)]| {
            fs::create_dir_all(dir.join(name)).unwrap();
            for (field, value) in fields {
                fs::write(dir.join(name).join(field), format!("{value}\n")).unwrap();
            }
        };
        put("axp288_fuel_gauge", &[("type", "Battery"), ("capacity", "40")]);
        put("axp288_charger", &[("type", "USB"), ("online", "0"), ("health", "Dead"), ("input_current_limit", "2000000")]);
        let refused = charger(&dir).unwrap();
        assert_eq!(charger_said(&refused), "; charger USB not taking power (Dead)");
        put("axp288_charger", &[("online", "1"), ("health", "Good")]);
        assert_eq!(charger_said(&charger(&dir).unwrap()), "; charger USB 2000 mA");
        put("axp288_charger", &[("online", "0"), ("health", "Unknown")]);
        assert!(charger(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pressure_is_read_where_the_kernel_has_it() {
        let dir = std::env::temp_dir().join(format!("saule-watch-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("cpu"), "some avg10=1.50 avg60=3.10 avg300=0.00 total=1\n").unwrap();
        fs::write(dir.join("io"), "some avg10=0.00 avg60=1.20 avg300=0.00 total=1\nfull avg10=0 avg60=0 avg300=0 total=0\n").unwrap();
        assert_eq!(pressure_from(&dir, "avg60"), "cpu 3.1% io 1.2%");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_too_large_lets_its_older_half_go() {
        let path = std::env::temp_dir().join(format!("saule-watch-append-{}", std::process::id()));
        let path = path.to_string_lossy().to_string();
        let _ = fs::remove_file(&path);
        for i in 0..100 {
            append(&path, 500, &format!("line {i:03}"));
        }
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("line 099\n"));
        assert!(!text.contains("line 000"));
        assert!(text.len() < 600);
        let _ = fs::remove_file(&path);
    }
}

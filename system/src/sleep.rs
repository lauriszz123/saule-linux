//! Sleep: every way into it, and what is seen to on the way out.
//!
//! Writing `mem` to `/sys/power/state` suspends the machine; the write
//! returns once it has woken. What `mem` means is the machine's:
//! `/sys/power/mem_sleep` says `deep` where the firmware keeps the memory
//! and all else is off (S3, most laptops to about 2019), else `s2idle`,
//! where everything is put to rest but nothing is cut (the only one on
//! newer laptops and on Bay Trail tablets). The kernel picks the one the
//! firmware says is right, so `mem` is written on all of them.
//!
//! The requests:
//!
//!   sleep             the person asked: the menu, a key, a button
//!   sleep idle        left alone (the window manager's times). Not while
//!                     something is under way (`awake.rs`): `busy` then
//!                     says what, and it is asked again a minute later
//!   sleep lid         closed, and still awake: it woke in a bag, or what
//!                     kept it awake is over
//!   sleep battery     nearly empty
//!   sleep ready       the window manager: the screen is dark, and locked
//!                     where it is to be. Going down waits for this a
//!                     moment (`NOTICE`), so that nothing of what was on
//!                     the screen is on it as it wakes
//!   sleep not         somebody is back: a sleep `idle` not begun is not
//!   sleep kept WHAT   what the window manager keeps it awake for, for the
//!                     log; nothing after the word when that is over
//!
//! How it went, in `power` (`power.rs`):
//!
//!   sleeping 0|1      it is about to sleep (or has not said it is back)
//!   sleeps N          how many times it has slept since it started
//!   slept SECONDS     how long in all, by the clock on the wall: the
//!                     programs' own clocks stand still meanwhile
//!   woken WHAT        what woke it last; `at-once WHAT` when that was
//!                     within seconds, and nobody's doing
//!   failed N WHY      how many times it could not, and why the last time
//!   busy N WHAT       how many times `idle` was not done, and for what

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::{power, sleeplog};

const STATE: &str = "/sys/power/state";
const STATS: &str = "/sys/power/suspend_stats";
const WAKERS: &str = "/sys/class/wakeup";
/// Where NVIDIA's own driver is told of sleep, when it is loaded.
const NVIDIA: &str = "/proc/driver/nvidia/suspend";

/// How long the window manager has to darken and lock the screen.
const NOTICE: Duration = Duration::from_millis(2500);
/// Asked again this soon after waking, it is the press that was made
/// before it slept, read late.
const SAME_PRESS: Duration = Duration::from_secs(2);
/// A driver that is not ready says so, and mostly is a moment later.
const TRIES: u32 = 3;
const BETWEEN: Duration = Duration::from_secs(2);
/// One that took this long to fail is stuck, not late: the kernel has
/// waited 20 seconds for it, every program stopped and the screen dark,
/// and would again.
const STUCK: Duration = Duration::from_secs(10);
/// Shorter than this, and nobody's doing, it did not really sleep.
const AT_ONCE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Asked,
    Idle,
    Lid,
    Battery,
}

impl Why {
    fn said(self) -> &'static str {
        match self {
            Why::Asked => "asked for",
            Why::Idle => "left alone",
            Why::Lid => "the lid was closed",
            Why::Battery => "the battery was nearly empty",
        }
    }
}

/// How it went, since the start.
#[derive(Clone)]
pub struct Told {
    pub sleeping: bool,
    pub sleeps: u64,
    pub slept: u64,
    pub woken: String,
    pub failed: u64,
    pub failure: String,
    pub busy: u64,
    pub busy_with: String,
}

impl Told {
    pub const NONE: Told = Told {
        sleeping: false,
        sleeps: 0,
        slept: 0,
        woken: String::new(),
        failed: 0,
        failure: String::new(),
        busy: 0,
        busy_with: String::new(),
    };

    pub fn lines(&self) -> Vec<String> {
        vec![
            format!("sleeping {}", u8::from(self.sleeping)),
            format!("sleeps {}", self.sleeps),
            format!("slept {}", self.slept),
            format!("woken {}", self.woken),
            format!("failed {} {}", self.failed, self.failure),
            format!("busy {} {}", self.busy, self.busy_with),
        ]
    }
}

static GOING: AtomicBool = AtomicBool::new(false);
/// Somebody is back: an `idle` sleep not begun is given up.
static NOT: AtomicBool = AtomicBool::new(false);
/// The lid closed as it was waking: it sleeps again.
static AGAIN: AtomicBool = AtomicBool::new(false);
static WOKE: Mutex<Option<Instant>> = Mutex::new(None);
static READY: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static KEPT: Mutex<String> = Mutex::new(String::new());

/// `sleep …`, as the head of this file has it.
pub fn ask(rest: &str) {
    let (word, value) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
    match word {
        "" => begin(Why::Asked),
        "idle" => begin(Why::Idle),
        "lid" => begin(Why::Lid),
        "battery" => begin(Why::Battery),
        "ready" => ready(),
        "not" => {
            NOT.store(true, Ordering::SeqCst);
            ready();
        }
        "kept" => kept("", value.trim()),
        _ => eprintln!("saule-system: unknown sleep request `{rest}`"),
    }
}

/// The lid, as its switch says (`power.rs`).
pub fn lid(closed: bool) {
    if !closed {
        AGAIN.store(false, Ordering::SeqCst);
        return;
    }
    if GOING.load(Ordering::SeqCst) {
        AGAIN.store(true, Ordering::SeqCst);
    } else {
        begin(Why::Lid);
    }
}

fn ready() {
    if let Ok(mut ready) = READY.0.lock() {
        *ready = true;
        READY.1.notify_all();
    }
}

/// Start going to sleep, on a thread of its own: requests are still read
/// meanwhile. Asked while it is going already, or by the press that sent
/// it to sleep, nothing more is done.
fn begin(why: Why) {
    let just_woke = WOKE.lock().is_ok_and(|woke| woke.is_some_and(|at| at.elapsed() < SAME_PRESS));
    if why == Why::Asked && just_woke {
        return;
    }
    if GOING.swap(true, Ordering::SeqCst) {
        return;
    }
    NOT.store(false, Ordering::SeqCst);
    if let Ok(mut ready) = READY.0.lock() {
        *ready = false;
    }
    std::thread::spawn(move || {
        let mut why = why;
        loop {
            go(why);
            if let Ok(mut woke) = WOKE.lock() {
                *woke = Some(Instant::now());
            }
            if !AGAIN.swap(false, Ordering::SeqCst) || !power::lid_sleeps() {
                break;
            }
            why = Why::Lid;
        }
        GOING.store(false, Ordering::SeqCst);
    });
}

fn go(why: Why) {
    if why == Why::Idle {
        if let Some(what) = crate::awake::busy() {
            kept("system", &what);
            power::tell(|told| {
                told.busy += 1;
                told.busy_with = what;
            });
            return;
        }
        kept("system", "");
        if NOT.load(Ordering::SeqCst) {
            return;
        }
    }
    power::tell(|told| told.sleeping = true);
    if let Ok(ready) = READY.0.lock() {
        let _ = READY.1.wait_timeout_while(ready, NOTICE, |ready| !*ready);
    }
    if why == Why::Idle && NOT.load(Ordering::SeqCst) {
        power::tell(|told| told.sleeping = false);
        return;
    }

    let charge = power::charge();
    sleeplog::going(why.said(), charge);
    let lid_closed = power::lid_closed();
    AGAIN.store(false, Ordering::SeqCst);
    let before = wakers(Path::new(WAKERS));
    let began = up();
    let went = down();
    let lasted = up().saturating_sub(began);
    let opened = lid_closed == Some(true) && power::lid_closed() == Some(false);
    sleeplog::back();

    match went {
        Ok(()) => {
            let (by, person) = woken_by(&before, &wakers(Path::new(WAKERS)), opened);
            let at_once = lasted < AT_ONCE && !person;
            let line = slept_line(why.said(), &by, lasted.as_secs(), charge, power::charge());
            sleeplog::add(&line);
            eprintln!("saule-system: {line}");
            power::tell(|told| {
                told.sleeping = false;
                told.sleeps += 1;
                told.slept += lasted.as_secs();
                told.woken = if at_once { format!("at-once {by}") } else { by };
            });
            crate::network::woke();
            crate::clock::woke();
        }
        Err(reason) => {
            let line = format!("did not sleep ({}): {reason}", why.said());
            sleeplog::add(&line);
            eprintln!("saule-system: {line}");
            for said in sleeplog::kernel_said(lasted) {
                sleeplog::add(&format!("  the kernel: {said}"));
            }
            power::tell(|told| {
                told.sleeping = false;
                told.failed += 1;
                told.failure = reason;
            });
        }
    }
}

/// `sleep` tried until it is done, a few times.
fn tries(
    between: Duration,
    stuck: Duration,
    mut sleep: impl FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let mut went = Err(String::new());
    for attempt in 0..TRIES {
        if attempt > 0 {
            std::thread::sleep(between);
        }
        let began = Instant::now();
        went = sleep();
        if went.is_ok() || began.elapsed() >= stuck {
            break;
        }
    }
    went
}

/// The machine put to sleep, and what goes with it: back when it has
/// woken, or why it would not.
fn down() -> Result<(), String> {
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    keep_usb_drives(Path::new("/sys/bus/usb/devices"));
    // NVIDIA's own driver keeps its chip's memory only when told the
    // machine is going to sleep, and told again once it is back
    // (`../init/src/graphics/nvidia.rs`); not told, it refuses to sleep.
    // nouveau's needs nothing.
    let nvidia = Path::new(NVIDIA).exists();
    if nvidia {
        if let Err(error) = fs::write(NVIDIA, "suspend") {
            let _ = fs::write(NVIDIA, "resume");
            return Err(format!("NVIDIA's driver would not get ready: {error}"));
        }
    }
    let went = tries(BETWEEN, STUCK, || {
        fs::write(STATE, "mem").map_err(|error| refusal(Path::new(STATS), &error.to_string()))
    });
    if nvidia {
        if let Err(error) = fs::write(NVIDIA, "resume") {
            eprintln!("saule-system: NVIDIA's driver did not wake: {error}");
        }
    }
    went
}

/// Why the kernel would not: which device refused, and at what.
fn refusal(stats: &Path, error: &str) -> String {
    let read = |name: &str| {
        fs::read_to_string(stats.join(name))
            .unwrap_or_default()
            .lines()
            .find(|line| !line.trim().is_empty())
            .map(|line| line.trim().to_string())
            .unwrap_or_default()
    };
    let (device, step) = (read("last_failed_dev"), read("last_failed_step"));
    match (device.is_empty(), step.is_empty()) {
        (false, _) => format!("{device} refused ({step}: {error})"),
        (true, false) => format!("{step}: {error}"),
        (true, true) => error.to_string(),
    }
}

/// Every USB drive known again as the same one after a sleep that cut its
/// power (`persist`): else it comes back as another, and what was mounted
/// from it, the stick the system was started from among them, is gone.
fn keep_usb_drives(devices: &Path) -> usize {
    let mut kept = 0;
    for entry in fs::read_dir(devices).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // A device's interfaces are folders beside it: 1-4, then 1-4:1.0.
        let Some((device, _)) = name.split_once(':') else {
            continue;
        };
        let class = fs::read_to_string(entry.path().join("bInterfaceClass")).unwrap_or_default();
        if class.trim() == "08" && fs::write(devices.join(device).join("power/persist"), "1").is_ok() {
            kept += 1;
        }
    }
    kept
}

/// Each thing that can wake the machine, by its device's name, with how
/// many times it has asked to.
fn wakers(folder: &Path) -> HashMap<String, u64> {
    let mut found = HashMap::new();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let read = |file: &str| fs::read_to_string(entry.path().join(file)).unwrap_or_default();
        let count: u64 = read("event_count").trim().parse().unwrap_or(0);
        *found.entry(read("name").trim().to_string()).or_insert(0) += count;
    }
    found
}

/// What woke it, in words, and whether that was somebody. The lid is
/// known by its switch; else whichever of the wakers asked meanwhile, a
/// button before a chip that passed it on.
fn woken_by(before: &HashMap<String, u64>, after: &HashMap<String, u64>, opened: bool) -> (String, bool) {
    if opened {
        return ("the lid opened".into(), true);
    }
    let mut asked: Vec<(u8, String, bool)> = after
        .iter()
        .filter(|(name, count)| **count > *before.get(*name).unwrap_or(&0))
        .map(|(name, _)| waker(name))
        .collect();
    asked.sort();
    match asked.into_iter().next() {
        Some((_, said, person)) => (said, person),
        None => ("something that did not say".into(), false),
    }
}

/// A waker's rank, what to call it, and whether it is somebody's doing.
fn waker(name: &str) -> (u8, String, bool) {
    let usb = name.split_once('-').is_some_and(|(bus, port)| {
        !bus.is_empty()
            && bus.bytes().all(|b| b.is_ascii_digit())
            && port.starts_with(|c: char| c.is_ascii_digit())
    });
    if name.contains("PNP0C0C") || name.contains("PWRBN") {
        (0, "the power button".into(), true)
    } else if name.contains("PNP0C0E") || name.contains("SLPBN") {
        (0, "the sleep button".into(), true)
    } else if name.contains("PNP0C0D") {
        (0, "the lid".into(), true)
    } else if name.starts_with("serio") || name == "i8042" || name.starts_with("gpio-keys") || name.starts_with("soc_button") {
        (0, "a key".into(), true)
    } else if usb {
        (1, format!("a USB device ({name})"), true)
    } else if name.contains("rtc") || name == "alarmtimer" {
        (2, "the clock's alarm".into(), false)
    } else if name.contains("ADP") || name.starts_with("AC") || name.contains("ACPI0003") {
        (3, "the charger".into(), false)
    } else if name.contains("BAT") || name.contains("PNP0C0A") {
        (4, "the battery".into(), false)
    } else {
        (5, name.to_string(), false)
    }
}

/// Seconds since the start with the time asleep in them, which the
/// clocks programs wait by do not count.
pub fn up() -> Duration {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is a valid timespec for the length of the call.
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

fn slept_line(why: &str, by: &str, seconds: u64, from: Option<u32>, to: Option<u32>) -> String {
    let mut line = format!("slept {seconds} s ({}): {why}; woken by {by}", sleeplog::span(seconds));
    if let (Some(from), Some(to)) = (from, to) {
        line.push_str(&format!("; battery {from}% → {to}%"));
    }
    line
}

/// What keeps it awake, written down as it begins and as it is over:
/// `by` "" what the window manager says, "system" what is seen here. The
/// window manager's is the one that counts while it has one.
fn kept(by: &str, what: &str) {
    let Ok(mut now) = KEPT.lock() else {
        return;
    };
    let mine = now.starts_with("system\t") == (by == "system") || now.is_empty();
    if !mine && what.is_empty() {
        return;
    }
    // A rate in brackets changes at each look; what it is does not.
    let plain = |said: &str| said.split(" (").next().unwrap_or("").to_string();
    let was = now.split_once('\t').map(|(_, what)| what.to_string()).unwrap_or_default();
    if plain(&was) == plain(what) {
        return;
    }
    if !was.is_empty() {
        sleeplog::add(&format!("no longer kept awake: {was}"));
    }
    if what.is_empty() {
        now.clear();
    } else {
        sleeplog::add(&format!("kept awake: {what}"));
        *now = format!("{by}\t{what}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-sleep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_driver_that_is_late_is_asked_again_and_a_stuck_one_is_not() {
        let now = Duration::ZERO;
        let mut asked = 0;
        let went = tries(now, STUCK, || {
            asked += 1;
            if asked < 3 { Err("1-4 refused".into()) } else { Ok(()) }
        });
        assert_eq!((went, asked), (Ok(()), 3));

        let mut asked = 0;
        let went = tries(now, Duration::from_millis(5), || {
            asked += 1;
            std::thread::sleep(Duration::from_millis(10));
            Err("freeze: Resource busy".into())
        });
        assert_eq!((went, asked), (Err("freeze: Resource busy".into()), 1));
    }

    #[test]
    fn what_woke_it_is_the_button_before_the_chip_that_passed_it_on() {
        let before: HashMap<String, u64> = [("0000:00:14.0".to_string(), 4), ("PNP0C0C:00".to_string(), 1)].into();
        let mut after = before.clone();
        assert_eq!(woken_by(&before, &after, false), ("something that did not say".into(), false));
        after.insert("0000:00:14.0".into(), 5);
        assert_eq!(woken_by(&before, &after, false), ("0000:00:14.0".into(), false));
        after.insert("1-4".into(), 1);
        assert_eq!(woken_by(&before, &after, false), ("a USB device (1-4)".into(), true));
        after.insert("PNP0C0C:00".into(), 2);
        assert_eq!(woken_by(&before, &after, false), ("the power button".into(), true));
        assert_eq!(woken_by(&before, &after, true), ("the lid opened".into(), true));
    }

    #[test]
    fn a_refusal_names_the_device_and_the_step() {
        let stats = folder("stats");
        assert_eq!(refusal(&stats, "Device or resource busy"), "Device or resource busy");
        fs::write(stats.join("last_failed_step"), "suspend\n\n").unwrap();
        fs::write(stats.join("last_failed_dev"), "\n0000:02:00.0\n").unwrap();
        assert_eq!(
            refusal(&stats, "Device or resource busy"),
            "0000:02:00.0 refused (suspend: Device or resource busy)"
        );
        fs::remove_dir_all(stats).unwrap();
    }

    #[test]
    fn usb_drives_are_kept_and_nothing_else_is_touched() {
        let devices = folder("usb");
        for (device, class) in [("1-4", "08"), ("1-5", "e0")] {
            fs::create_dir_all(devices.join(device).join("power")).unwrap();
            fs::write(devices.join(device).join("power/persist"), "0").unwrap();
            fs::create_dir_all(devices.join(format!("{device}:1.0"))).unwrap();
            fs::write(devices.join(format!("{device}:1.0/bInterfaceClass")), format!("{class}\n")).unwrap();
        }
        assert_eq!(keep_usb_drives(&devices), 1);
        assert_eq!(fs::read_to_string(devices.join("1-4/power/persist")).unwrap(), "1");
        assert_eq!(fs::read_to_string(devices.join("1-5/power/persist")).unwrap(), "0");
        fs::remove_dir_all(devices).unwrap();
    }

    #[test]
    fn a_sleep_is_said_with_how_long_why_and_what_ended_it() {
        assert_eq!(
            slept_line("left alone", "the lid opened", 43_740, Some(31), Some(24)),
            "slept 43740 s (12 h 9 min): left alone; woken by the lid opened; battery 31% → 24%"
        );
        assert_eq!(slept_line("asked for", "a key", 9, None, None), "slept 9 s (9 s): asked for; woken by a key");
    }

    #[test]
    fn the_window_manager_reads_how_it_went() {
        let told = Told { sleeps: 2, slept: 70, woken: "a key".into(), failed: 1, failure: "1-4 refused".into(), ..Told::NONE };
        assert_eq!(
            told.lines(),
            ["sleeping 0", "sleeps 2", "slept 70", "woken a key", "failed 1 1-4 refused", "busy 0 "]
        );
    }
}

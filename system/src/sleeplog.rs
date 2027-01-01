//! What is written down of sleep, kept across starts, and what a report
//! says of it: how often the machine slept, for how long, what woke it,
//! what kept it from sleeping, and when it could not or did not come back.
//!
//!   /data/system/saule-sleep.log   a line for each
//!   /data/system/sleeping          there only while it sleeps: found at
//!                                  a start, it went to sleep and never
//!                                  woke (or its battery ran out)

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::watch;

const LOG: &str = "/data/system/saule-sleep.log";
const MARK: &str = "/data/system/sleeping";
/// How large the log may grow before its older half goes.
const MOST: u64 = 96 * 1024;
/// At this charge or under as it went to sleep, one that did not wake is
/// more likely to have run out.
const LOW: u32 = 10;
/// How many of the last lines a report has.
const LAST: usize = 60;

pub fn add(line: &str) {
    watch::append(LOG, MOST, &format!("{} {line}", watch::clock(watch::now(), true)));
}

/// About to sleep: noted where a start finds it, written out to the disk.
pub fn going(why: &str, charge: Option<u32>) {
    if !Path::new("/data/system").is_dir() {
        return;
    }
    let charge = charge.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
    let text = format!("{}\t{charge}\t{why}\n", watch::clock(watch::now(), true));
    if fs::write(MARK, text).is_ok() {
        if let Ok(file) = fs::File::open(MARK) {
            let _ = file.sync_all();
        }
    }
}

pub fn back() {
    let _ = fs::remove_file(MARK);
}

/// At the start: a sleep that was never come back from is written down.
pub fn start() {
    let Ok(text) = fs::read_to_string(MARK) else {
        return;
    };
    let _ = fs::remove_file(MARK);
    if let Some(line) = never_woke(&text) {
        add(&line);
        eprintln!("saule-system: {line}");
    }
}

fn never_woke(mark: &str) -> Option<String> {
    let mut fields = mark.trim().split('\t');
    let (at, charge, why) = (fields.next()?, fields.next()?, fields.next()?);
    let charge: Option<u32> = charge.parse().ok();
    let end = match charge {
        Some(c) if c <= LOW => ": its battery may have run out",
        _ => "",
    };
    let charge = charge.map(|c| format!(", battery {c}%")).unwrap_or_default();
    Some(format!("did not wake: asleep since {at} ({why}{charge}), and started anew{end}"))
}

/// The kernel's words about sleep, for one that failed that began `ago`.
pub fn kernel_said(ago: std::time::Duration) -> Vec<String> {
    let mut buffer = vec![0u8; 256 * 1024];
    // SAFETY: SYSLOG_ACTION_READ_ALL (3) writes at most the length given
    // into the buffer, which is that long.
    let got = unsafe { libc::klogctl(3, buffer.as_mut_ptr().cast(), buffer.len() as libc::c_int) };
    buffer.truncate(got.max(0) as usize);
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a valid timespec for the length of the call. The
    // kernel's lines have this clock's times, near enough.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    let from = now.tv_sec as f64 + now.tv_nsec as f64 / 1e9 - ago.as_secs_f64() - 0.5;
    about_sleep(&String::from_utf8_lossy(&buffer), from)
}

/// `<6>[  228.163867] PM: suspend entry (deep)`, from `from` on.
fn about_sleep(kernel: &str, from: f64) -> Vec<String> {
    let at = |line: &str| -> Option<f64> { line.split_once('[')?.1.split_once(']')?.0.trim().parse().ok() };
    let lines: Vec<&str> = kernel
        .lines()
        .filter(|line| at(line).is_some_and(|at| at >= from))
        .map(|line| line.split_once("] ").map_or(line, |(_, said)| said))
        .filter(|line| {
            ["PM: ", "refused to", "Freezing", "failed to suspend", "returns -"].iter().any(|word| line.contains(word))
        })
        .collect();
    lines.iter().rev().take(6).rev().map(|line| line.trim().to_string()).collect()
}

/// "12 h 9 min", "9 min", "40 s".
pub fn span(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => format!("{seconds} s"),
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// The report's section.
pub fn report() -> String {
    let way = fs::read_to_string("/sys/power/mem_sleep").unwrap_or_default();
    let log = fs::read_to_string(LOG).unwrap_or_default();
    report_of(way.trim(), &log)
}

fn report_of(way: &str, log: &str) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "how it sleeps: {}", if way.is_empty() { "it cannot" } else { way });
    let after = |line: &str, word: &str| line.get(17..).and_then(|said| said.strip_prefix(word)).map(str::to_string);
    let lengths: Vec<u64> = log
        .lines()
        .filter_map(|line| after(line, "slept "))
        .filter_map(|rest| rest.split_whitespace().next()?.parse().ok())
        .collect();
    let count = |word: &str| log.lines().filter(|line| after(line, word).is_some()).count();
    let since = log.lines().next().and_then(|line| line.get(..16)).unwrap_or("the start");
    let _ = writeln!(
        text,
        "since {since}: slept {} times, {} in all; could not {} times; did not wake {} times; kept awake {} times",
        lengths.len(),
        span(lengths.iter().sum()),
        count("did not sleep"),
        count("did not wake"),
        count("kept awake"),
    );
    let lines: Vec<&str> = log.lines().collect();
    for line in lines.iter().skip(lines.len().saturating_sub(LAST)) {
        let _ = writeln!(text, "{line}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_says_how_often_and_how_long_it_slept() {
        let log = "2026-12-31 01:24 slept 43740 s (12 h 9 min): the lid was closed; woken by the lid opened; battery 31% → 24%\n\
                   2026-12-31 14:00 kept awake: a film in Firefox\n\
                   2026-12-31 14:40 no longer kept awake: a film in Firefox\n\
                   2026-12-31 14:50 did not sleep (left alone): 1-4 refused (suspend: busy)\n\
                   2026-12-31 15:00 slept 60 s (1 min): left alone; woken by a key\n";
        let text = report_of("s2idle [deep]", log);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("how it sleeps: s2idle [deep]"));
        assert_eq!(
            lines.next(),
            Some("since 2026-12-31 01:24: slept 2 times, 12 h 10 min in all; could not 1 times; did not wake 0 times; kept awake 1 times")
        );
        assert_eq!(lines.count(), 5);
        assert!(report_of("", "").starts_with("how it sleeps: it cannot\nsince the start: slept 0 times, 0 s"));
    }

    #[test]
    fn one_that_never_woke_is_said_with_when_and_how_full_it_was() {
        assert_eq!(
            never_woke("2026-12-31 01:24\t31\tleft alone\n").unwrap(),
            "did not wake: asleep since 2026-12-31 01:24 (left alone, battery 31%), and started anew"
        );
        assert!(never_woke("2026-12-31 01:24\t4\tleft alone\n").unwrap().ends_with("its battery may have run out"));
        assert!(never_woke("2026-12-31 01:24\t-\tasked for\n").unwrap().contains("(asked for), and"));
        assert_eq!(never_woke("half"), None);
    }

    #[test]
    fn the_kernel_s_words_about_sleep_are_its_last_ones() {
        let kernel = "<6>[    1.0] usb 1-4: new device\n<6>[   90.1] PM: suspend entry (deep)\n<3>[   90.4] xhci_hcd 0000:00:14.0: PM: failed to suspend async: error -16\n<6>[   90.5] eth0: up\n";
        assert_eq!(
            about_sleep(kernel, 60.0),
            ["PM: suspend entry (deep)", "xhci_hcd 0000:00:14.0: PM: failed to suspend async: error -16"]
        );
        // Not those of the sleep before.
        assert!(about_sleep(kernel, 95.0).is_empty());
    }
}

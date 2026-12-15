//! The processor, for the report: the busy threads, each program's
//! share, the web engine and what its pages loaded, and where each Saule
//! program's time went.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::text::*;

/// Each program that has used the processor for a tenth of a second or
/// more: the seconds it has, its share of the time since it started (of
/// one core: two cores busy are 200%), and its command; busiest first. And
/// the kernel's own time, all of it, from `/proc/stat`.
/// For each of WebKit's processes, the libraries it has mapped that say
/// how it plays video and draws: GStreamer's plugins (`libgstva` is the
/// chip decoding, `libgstlibav` and `libgstvpx` the processor), VA-API and
/// its driver, Mesa's drivers, libvpx and libavcodec.
/// Which web engine is installed (pkg's list of what is), whether an
/// update's is still waiting to go in, and how the install stands.
pub(super) fn web_engine(installed: &str, waiting: bool, tools: &str) -> String {
    let version = installed
        .lines()
        .find_map(|line| line.strip_prefix("saule-webkit\t"))
        .and_then(|rest| rest.split('\t').next())
        .unwrap_or("none");
    let state = tools
        .lines()
        .find_map(|line| line.strip_prefix("state\t"))
        .unwrap_or("unknown");
    format!(
        "  engine installed: saule-webkit {version}; an update's waiting to go in: {}; tools: {state}\n",
        if waiting { "yes" } else { "no" }
    )
}

pub(super) fn web_loaded(proc: &Path) -> String {
    let mut text = String::new();
    let mut pids: Vec<u32> = fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .collect();
    pids.sort_unstable();
    for pid in pids {
        let folder = proc.join(pid.to_string());
        let command = read(&folder.join("cmdline").to_string_lossy()).replace('\0', " ");
        let command = command.trim();
        if !command.contains("wpe-webkit-2.0/WPE") || command.starts_with("/usr/bin/bwrap") {
            continue;
        }
        let maps = read(&folder.join("maps").to_string_lossy());
        let mut names: Vec<&str> = maps
            .lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .filter_map(|path| path.rsplit('/').next())
            .filter(|name| {
                name.starts_with("libgst")
                    && (name.contains("va") || name.contains("libav") || name.contains("vpx") || name.contains("dav1d") || name.contains("openh264") || name.contains("gl"))
                    || name.ends_with("_drv_video.so")
                    || name.ends_with("_dri.so")
                    || name.starts_with("libgallium")
                    || name.starts_with("libva")
                    || name.starts_with("libvpx")
                    || name.starts_with("libavcodec")
                    || name.starts_with("libdav1d")
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        let _ = writeln!(text, "{pid:>5} {command}");
        if names.is_empty() {
            let _ = writeln!(text, "      none of them");
        } else {
            let _ = writeln!(text, "      {}", names.join(" "));
        }
    }
    if text.is_empty() {
        text.push_str("no web page process running\n");
    }
    text
}

pub(super) fn busy(proc: &Path) -> String {
    // The kernel counts in ticks of this many a second (`USER_HZ`), which
    // is 100 on every architecture Saule Linux runs on.
    const TICKS: f64 = 100.0;
    let up = read(&proc.join("uptime").to_string_lossy())
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mut rows: Vec<(f64, f64, String)> = Vec::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let stat = read(&entry.path().join("stat").to_string_lossy());
        // The command, in brackets, can hold spaces: what follows it is
        // read from after its closing bracket.
        let Some(close) = stat.rfind(')') else {
            continue;
        };
        let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
        let number = |i: usize| {
            rest.get(i)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        // Fields 14, 15 and 22 of stat(5), counted from the state (3).
        let used = (number(11) + number(12)) / TICKS;
        let started = number(19) / TICKS;
        if used < 0.1 {
            continue;
        }
        let lived = (up - started).max(0.01);
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        let command = if command.trim().is_empty() {
            stat[stat.find('(').map_or(0, |i| i + 1)..close].to_string()
        } else {
            command.trim().to_string()
        };
        rows.push((used, used / lived * 100.0, format!("{pid:>5} {command}")));
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut text = String::new();
    for (used, share, who) in rows {
        let _ = writeln!(text, "{used:8.1} s {share:5.1}%  {who}");
    }
    // The first line of /proc/stat: user, nice, system, idle, iowait,
    // irq, softirq, … in ticks, every core together.
    let all = read(&proc.join("stat").to_string_lossy());
    let ticks: Vec<f64> = all
        .lines()
        .next()
        .unwrap_or("")
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if ticks.len() >= 7 {
        let total: f64 = ticks.iter().sum::<f64>().max(1.0);
        let share = |i: usize| ticks[i] / total * 100.0;
        let _ = writeln!(
            text,
            "all cores: user {:.1}%, system {:.1}%, interrupts {:.1}%, waiting for disks {:.1}%, idle {:.1}%",
            share(0) + share(1),
            share(2),
            share(5) + share(6),
            share(4),
            share(3)
        );
    }
    text
}

/// One thread's processor time so far, in ticks: in programs (user) and
/// in the kernel for it (system); and who it is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Thread {
    user: u64,
    system: u64,
    /// The process's number and command, and the thread's own name.
    pid: u32,
    command: String,
    name: String,
}

/// Every thread of every process under `proc`, by thread number.
pub(crate) fn threads(proc: &Path) -> std::collections::HashMap<u32, Thread> {
    let mut all = std::collections::HashMap::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        for task in fs::read_dir(entry.path().join("task")).into_iter().flatten().flatten() {
            let Ok(tid) = task.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let stat = read(&task.path().join("stat").to_string_lossy());
            if let Some(thread) = thread_of(&stat, pid, &command) {
                all.insert(tid, thread);
            }
        }
    }
    all
}

/// A thread from its `stat` line: its name is in brackets (and may hold
/// spaces), utime and stime are fields 14 and 15.
pub(super) fn thread_of(stat: &str, pid: u32, command: &str) -> Option<Thread> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat[open + 1..close].to_string();
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    let number = |i: usize| rest.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let command = if command.trim().is_empty() {
        format!("[{name}]")
    } else {
        command.trim().chars().take(90).collect()
    };
    Some(Thread {
        user: number(11),
        system: number(12),
        pid,
        command,
        name,
    })
}

/// What was busy between two looks: each thread that used the processor,
/// its share of one core, in programs and in the kernel; busiest first.
/// And the machine as a whole, from the two `/proc/stat`s.
pub(crate) fn busy_now(
    before: &std::collections::HashMap<u32, Thread>,
    after: &std::collections::HashMap<u32, Thread>,
    stat_before: &str,
    stat_after: &str,
    seconds: f64,
) -> String {
    let ticks = |stat: &str| -> Vec<u64> {
        stat.lines()
            .next()
            .unwrap_or("")
            .split_whitespace()
            .skip(1)
            .filter_map(|s| s.parse().ok())
            .collect()
    };
    let (a, b) = (ticks(stat_before), ticks(stat_after));
    let mut text = String::new();
    if a.len() >= 7 && b.len() >= 7 {
        let d: Vec<u64> = b.iter().zip(&a).map(|(b, a)| b.saturating_sub(*a)).collect();
        let total = d.iter().take(8).sum::<u64>().max(1) as f64;
        let share = |i: usize| d[i] as f64 / total * 100.0;
        let _ = writeln!(
            text,
            "all cores: user {:.1}%, system {:.1}%, interrupts {:.1}%, waiting for disks {:.1}%, idle {:.1}%",
            share(0) + share(1),
            share(2),
            share(5) + share(6),
            share(4),
            share(3)
        );
    }
    // Ticks are hundredths of a second: a share of one core over the
    // `seconds` between the two looks.
    let window = seconds * 100.0;
    let mut rows: Vec<(u64, String)> = Vec::new();
    for (tid, now) in after {
        let (user, system) = match before.get(tid) {
            Some(was) => (
                now.user.saturating_sub(was.user),
                now.system.saturating_sub(was.system),
            ),
            None => (now.user, now.system),
        };
        if user + system == 0 {
            continue;
        }
        let pct = |t: u64| t as f64 / window * 100.0;
        rows.push((
            user + system,
            format!(
                "{:5.1}%  user {:5.1}% kernel {:5.1}%  {:>5} {:<15} {}",
                pct(user + system),
                pct(user),
                pct(system),
                now.pid,
                now.name,
                now.command
            ),
        ));
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let _ = writeln!(
        text,
        "  of one core   in programs / in the kernel   pid thread          command"
    );
    for (_, row) in rows.into_iter().take(25) {
        let _ = writeln!(text, "{row}");
    }
    text
}

/// The start of each Saule program's own profile (`SAULE_PROFILE`, which a
/// stick made for finding out sets to `/tmp/saule-profile-%p.txt`): the
/// functions it spent most of its time in, under its command. Nothing
/// when no program keeps one.
pub(super) fn profiles(tmp: &Path) -> String {
    /// Lines of each: the heading and the busiest functions.
    const LINES: usize = 34;
    let mut text = String::new();
    let mut files: Vec<_> = fs::read_dir(tmp)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("saule-profile-")
        })
        .map(|e| e.path())
        .collect();
    files.sort();
    for file in files {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let pid = name
            .trim_start_matches("saule-profile-")
            .trim_end_matches(".txt");
        let command = read(&format!("/proc/{pid}/cmdline")).replace('\0', " ");
        let command = if command.trim().is_empty() {
            "(ended)".to_string()
        } else {
            command.trim().to_string()
        };
        let _ = writeln!(text, "-- {pid} {command}");
        for line in read(&file.to_string_lossy()).lines().take(LINES) {
            let _ = writeln!(text, "{line}");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_s_share_is_of_one_core_over_the_window() {
        let stat = "5 (saule worker) S 1 5 5 0 -1 0 0 0 0 0 30 20 0 0 20 0 3 0 100";
        let was = super::thread_of(stat, 5, "/bin/saule run /bin/session").unwrap();
        assert_eq!((was.user, was.system, was.name.as_str()), (30, 20, "saule worker"));
        let mut now = was.clone();
        now.user += 250;
        now.system += 100;
        let before = std::collections::HashMap::from([(7, was)]);
        let after = std::collections::HashMap::from([(7, now)]);
        let text = super::busy_now(&before, &after, "cpu 0 0 0 0 0 0 0", "cpu 600 0 400 0 0 0 0", 5.0);
        assert!(text.contains("all cores: user 60.0%, system 40.0%"), "{text}");
        assert!(text.contains(" 70.0%  user  50.0% kernel  20.0%      5 saule worker"), "{text}");
    }

    #[test]
    fn the_programs_that_use_the_processor_are_listed_with_the_kernels_total() {
        // This test's own process has used some; the machine as a whole
        // has a first line in /proc/stat.
        let text = busy(Path::new("/proc"));
        assert!(
            text.lines()
                .last()
                .unwrap_or("")
                .starts_with("all cores: user "),
            "{text}"
        );
        for line in text.lines().filter(|l| !l.starts_with("all cores")) {
            let mut words = line.split_whitespace();
            assert!(
                words.next().unwrap().parse::<f64>().unwrap() >= 0.1,
                "{line}"
            );
            assert_eq!(words.next(), Some("s"), "{line}");
            assert!(words.next().unwrap().ends_with('%'), "{line}");
        }
    }

    #[test]
    fn the_web_engine_is_named_with_its_version() {
        let installed = "libfoo\t1.0\tneeded\nsaule-webkit\t2.54.4-saule202612102050\tasked\n";
        let said = web_engine(installed, true, "state\tinstalling\ncount\t0\n");
        assert_eq!(
            said,
            "  engine installed: saule-webkit 2.54.4-saule202612102050; an update's waiting to go in: yes; tools: installing\n"
        );
        assert!(web_engine("", false, "").contains("saule-webkit none;"));
    }
}

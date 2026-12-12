//! One process up close, and what can be done to it: `saule-tasks info
//! PID` prints what `/proc` says of it, a line a thing, then `end`:
//!
//!   name|state|user|ppid|nice|priority|threads|started|cputime  VALUE
//!   command|program|cwd|cgroup                                  VALUE
//!   rss|virtual|swap|anon|file|shared       kB
//!   switches  VOLUNTARY INVOLUNTARY
//!   io        READ WRITTEN                  bytes since it started
//!   file      FD TARGET                     each open file (to 400)
//!   env       NAME=VALUE                    where it may be read
//!
//! `signal PID NAME` sends TERM, KILL, HUP, INT, STOP, CONT, USR1 or USR2;
//! `renice PID N` sets how nice it is to others, -20 to 19. Refused, each
//! says why and exits 1.

use std::fs;

pub fn info(pid: Option<&String>) -> i32 {
    let Some(pid) = pid.and_then(|p| p.parse::<i32>().ok()).filter(|p| *p > 0) else {
        eprintln!("saule-tasks: which process? Give its number.");
        return 2;
    };
    let folder = format!("/proc/{pid}");
    let Ok(stat) = fs::read_to_string(format!("{folder}/stat")) else {
        eprintln!("It has already ended.");
        return 1;
    };
    let mut out = String::new();
    let mut line = |key: &str, value: String| out.push_str(&format!("{key}\t{}\n", clean(&value)));

    // stat: after the name in brackets, state(0) ppid(1) … priority(15)
    // nice(16) threads(17) … starttime(19).
    let close = stat.rfind(')').unwrap_or(0);
    let open = stat.find('(').unwrap_or(0);
    let rest: Vec<&str> = stat.get(close + 1..).unwrap_or("").split_whitespace().collect();
    let field = |at: usize| rest.get(at).copied().unwrap_or("").to_string();
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let boot = boot_time();
    line("name", stat.get(open + 1..close).unwrap_or("").to_string());
    line("state", state(&field(0)));
    line("ppid", field(1));
    line("priority", field(15));
    line("nice", field(16));
    line("threads", field(17));
    let started = field(19).parse::<u64>().unwrap_or(0) / ticks + boot;
    line("started", started.to_string());
    let used = field(11).parse::<u64>().unwrap_or(0) + field(12).parse::<u64>().unwrap_or(0);
    line("cputime", (used * 10 / ticks).to_string());

    let command = fs::read(format!("{folder}/cmdline")).unwrap_or_default();
    let words: Vec<String> = command
        .split(|b| *b == 0)
        .filter(|w| !w.is_empty())
        .map(|w| String::from_utf8_lossy(w).into_owned())
        .collect();
    line("command", words.join(" "));
    let link = |name: &str| {
        fs::read_link(format!("{folder}/{name}")).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
    };
    line("program", link("exe"));
    line("cwd", link("cwd"));
    line("cgroup", fs::read_to_string(format!("{folder}/cgroup")).unwrap_or_default().trim().to_string());

    let status = fs::read_to_string(format!("{folder}/status")).unwrap_or_default();
    let mut voluntary = String::from("-1");
    let mut involuntary = String::from("-1");
    for l in status.lines() {
        let Some((key, value)) = l.split_once(':') else { continue };
        let first = value.split_whitespace().next().unwrap_or("").to_string();
        match key {
            "Uid" => line("uid", first),
            "VmRSS" => line("rss", first),
            "VmSize" => line("virtual", first),
            "VmSwap" => line("swap", first),
            "RssAnon" => line("anon", first),
            "RssFile" => line("file", first),
            "RssShmem" => line("shared", first),
            "voluntary_ctxt_switches" => voluntary = first,
            "nonvoluntary_ctxt_switches" => involuntary = first,
            _ => {}
        }
    }
    out.push_str(&format!("switches\t{voluntary}\t{involuntary}\n"));

    let io = fs::read_to_string(format!("{folder}/io")).unwrap_or_default();
    let counter = |name: &str| {
        io.lines()
            .find_map(|l| l.strip_prefix(name).map(|v| v.trim().to_string()))
            .unwrap_or_else(|| "-1".to_string())
    };
    out.push_str(&format!("io\t{}\t{}\n", counter("read_bytes:"), counter("write_bytes:")));

    if let Ok(fds) = fs::read_dir(format!("{folder}/fd")) {
        let mut open: Vec<(i32, String)> = fds
            .flatten()
            .filter_map(|e| {
                let fd = e.file_name().to_str()?.parse::<i32>().ok()?;
                let target = fs::read_link(e.path()).ok()?.to_string_lossy().into_owned();
                Some((fd, target))
            })
            .collect();
        open.sort();
        for (fd, target) in open.into_iter().take(400) {
            out.push_str(&format!("fd\t{fd}\t{}\n", clean(&target)));
        }
    }
    if let Ok(env) = fs::read(format!("{folder}/environ")) {
        for pair in env.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            out.push_str(&format!("env\t{}\n", clean(&String::from_utf8_lossy(pair))));
        }
    }
    out.push_str("end\n");
    print!("{out}");
    0
}

/// When the machine started, in seconds since 1970.
fn boot_time() -> u64 {
    fs::read_to_string("/proc/stat")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("btime ").and_then(|v| v.trim().parse().ok()))
        .unwrap_or(0)
}

/// A process's state in words.
fn state(letter: &str) -> String {
    match letter {
        "R" => "Running",
        "S" => "Sleeping",
        "D" => "Waiting for a disk",
        "T" | "t" => "Stopped",
        "Z" => "Ended, not yet collected",
        "I" => "Idle",
        _ => letter,
    }
    .to_string()
}

pub fn signal(pid: Option<&String>, name: Option<&String>) -> i32 {
    let number = match name.map(|n| n.trim_start_matches("SIG").to_ascii_uppercase()).as_deref() {
        Some("TERM") => libc::SIGTERM,
        Some("KILL") => libc::SIGKILL,
        Some("HUP") => libc::SIGHUP,
        Some("INT") => libc::SIGINT,
        Some("STOP") => libc::SIGSTOP,
        Some("CONT") => libc::SIGCONT,
        Some("USR1") => libc::SIGUSR1,
        Some("USR2") => libc::SIGUSR2,
        _ => {
            eprintln!("saule-tasks: which signal? TERM, KILL, HUP, INT, STOP, CONT, USR1 or USR2.");
            return 2;
        }
    };
    super::signal(pid, number)
}

pub fn renice(pid: Option<&String>, nice: Option<&String>) -> i32 {
    let (Some(pid), Some(nice)) = (
        pid.and_then(|p| p.parse::<u32>().ok()).filter(|p| *p > 1),
        nice.and_then(|n| n.parse::<i32>().ok()).filter(|n| (-20..=19).contains(n)),
    ) else {
        eprintln!("saule-tasks: renice PID N, N from -20 to 19.");
        return 2;
    };
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) } == 0 {
        return 0;
    }
    let error = std::io::Error::last_os_error();
    let why = match error.raw_os_error() {
        Some(libc::EACCES) | Some(libc::EPERM) => {
            "Only the system can give a process a higher priority, or change another account's."
        }
        Some(libc::ESRCH) => "It has already ended.",
        _ => "The priority could not be changed.",
    };
    eprintln!("{why}");
    1
}

fn clean(text: &str) -> String {
    text.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_said_in_words() {
        assert_eq!(state("S"), "Sleeping");
        assert_eq!(state("Z"), "Ended, not yet collected");
    }

    #[test]
    fn its_own_details_can_be_read() {
        let me = std::process::id().to_string();
        assert_eq!(info(Some(&me)), 0);
    }
}

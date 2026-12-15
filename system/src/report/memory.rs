//! Memory by program, for the report: what each holds, its standing, the
//! window manager's memory group, and (`smaps`) what a Saule program's
//! memory is made of.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use super::text::*;

/// A process's nice, from its `/proc/PID/stat`: the 19th field, counted
/// past the name in brackets (which may hold spaces).
pub(super) fn nice_of(stat: &str) -> String {
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().nth(16))
        .unwrap_or("")
        .to_string()
}

/// The memory each program holds (resident, and swapped out), the
/// biggest first, a megabyte or more; then how full swap is, and the
/// compressed swap in memory: what it holds and what that takes.
/// The window manager's memory group (init's `groups.rs`): what it holds
/// and has in swap, what is kept of it, who is in it, and how often the
/// kernel took from it all the same (`low`, `min` in `memory.events`).
pub(super) fn window_managers_group(group: &Path) -> String {
    if !group.join("cgroup.procs").exists() {
        return "window manager's memory group: none\n".to_string();
    }
    let get = |name: &str| read(&group.join(name).to_string_lossy()).trim().to_string();
    let mb = |name: &str| match get(name).parse::<f64>() {
        Ok(n) => format!("{:.0} MB", n / 1048576.0),
        Err(_) => get(name),
    };
    let events: Vec<String> = get("memory.events")
        .lines()
        .filter(|l| l.starts_with("low ") || l.starts_with("min ") || l.starts_with("oom "))
        .map(|l| l.to_string())
        .collect();
    let procs: Vec<String> = get("cgroup.procs").lines().map(|l| l.to_string()).collect();
    format!(
        "window manager's memory group: holds {}, swapped {}, never taken {}, kept {}; taken from anyway: {}; processes {}\n",
        mb("memory.current"),
        mb("memory.swap.current"),
        mb("memory.min"),
        mb("memory.low"),
        events.join(", "),
        procs.join(" ")
    )
}

pub(super) fn memory_by_program(proc: &Path) -> String {
    let kb = |status: &str, field: &str| -> f64 {
        status
            .lines()
            .find(|l| l.starts_with(field))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|n| n.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // Of what is resident: the program's own (its heap: an interpreter's
    // objects), the files it maps (its code, its fonts), and what it
    // shares (pictures it hands the graphics chip, a window's pixels).
    let mb = |status: &str, field: &str| kb(status, field) / 1024.0;
    let mut rows: Vec<(f64, f64, String)> = Vec::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let status = read(&entry.path().join("status").to_string_lossy());
        let (resident, swapped) = (
            kb(&status, "VmRSS:") / 1024.0,
            kb(&status, "VmSwap:") / 1024.0,
        );
        if resident + swapped < 1.0 {
            continue;
        }
        let command = read(&entry.path().join("cmdline").to_string_lossy()).replace('\0', " ");
        let command: String = command.trim().chars().take(100).collect();
        // Its standing (init's `standing.rs`): nice, and the score that
        // says who is ended first when memory runs out.
        let nice = nice_of(&read(&entry.path().join("stat").to_string_lossy()));
        let score = first_line(&entry.path().join("oom_score_adj").to_string_lossy());
        let (own, files, shared) = (
            mb(&status, "RssAnon:"),
            mb(&status, "RssFile:"),
            mb(&status, "RssShmem:"),
        );
        rows.push((
            resident,
            swapped,
            format!("{own:5.0} {files:5.0} {shared:6.0}   {nice:>4} {score:>5} {pid:>5} {command}"),
        ));
    }
    rows.sort_by(|a, b| (b.0 + b.1).total_cmp(&(a.0 + a.1)));
    let mut text = String::from("  resident  swapped    own files shared   nice score   pid\n");
    for (resident, swapped, who) in rows {
        let _ = writeln!(text, "{resident:7.0} MB {swapped:5.0} MB  {who}");
    }
    // What the Saule programs' memory is made of: their objects, their
    // pictures, the graphics driver's buffers.
    text.push_str(&super::smaps::saule_programs(proc));
    text.push_str(&read(&proc.join("swaps").to_string_lossy()));
    text.push_str(&window_managers_group(Path::new("/sys/fs/cgroup/window-manager")));
    // zram's mm_stat: what was put in, what that came to, and the memory
    // it takes, in bytes.
    let stat: Vec<f64> = read("/sys/block/zram0/mm_stat")
        .split_whitespace()
        .filter_map(|n| n.parse().ok())
        .collect();
    if stat.len() >= 3 {
        let mb = |n: f64| n / 1048576.0;
        let _ = writeln!(
            text,
            "zram: {:.0} MB held in {:.0} MB ({:.0} MB of memory)",
            mb(stat[0]),
            mb(stat[1]),
            mb(stat[2])
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_managers_group_is_said_with_how_often_it_was_taken_from() {
        let group = std::env::temp_dir().join(format!("saule-report-group-{}", std::process::id()));
        let _ = fs::remove_dir_all(&group);
        fs::create_dir_all(&group).unwrap();
        fs::write(group.join("cgroup.procs"), "127\n").unwrap();
        fs::write(group.join("memory.current"), (80u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.swap.current"), "0").unwrap();
        fs::write(group.join("memory.min"), (112u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.low"), (256u64 * 1048576).to_string()).unwrap();
        fs::write(group.join("memory.events"), "low 3\nhigh 0\nmax 0\noom 0\noom_kill 0\nmin 0\n").unwrap();
        let said = window_managers_group(&group);
        assert!(said.contains("holds 80 MB, swapped 0 MB, never taken 112 MB, kept 256 MB"), "{said}");
        assert!(said.contains("low 3, oom 0, min 0"), "{said}");
        assert!(said.contains("processes 127"), "{said}");
        let _ = fs::remove_dir_all(&group);
        assert_eq!(window_managers_group(&group), "window manager's memory group: none\n");
    }

    #[test]
    fn the_nice_is_read_past_a_name_with_spaces() {
        let stat = "89 (saule run x) S 1 89 89 0 -1 4194560 100 0 0 0 5 3 0 0 10 -10 3 0 200 1000 50";
        assert_eq!(nice_of(stat), "-10");
        assert_eq!(nice_of("nonsense"), "");
    }

    #[test]
    fn the_programs_holding_memory_are_listed_biggest_first() {
        let text = memory_by_program(Path::new("/proc"));
        let sizes: Vec<f64> = text
            .lines()
            .skip(1)
            .take_while(|l| l.contains(" MB "))
            .map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                w[0].parse::<f64>().unwrap() + w[2].parse::<f64>().unwrap()
            })
            .collect();
        assert!(!sizes.is_empty(), "{text}");
        // Rounded each, so sorted to within a megabyte.
        assert!(sizes.windows(2).all(|p| p[0] + 1.0 >= p[1]), "{text}");
    }
}

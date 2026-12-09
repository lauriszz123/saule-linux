//! Who goes first: each program's share of the processor and the disk,
//! and who the kernel ends first when memory runs out.
//!
//! The netbook has one Atom core with two threads and 1 GB. With every
//! program equal, a web page that keeps both threads busy takes as much
//! as the window manager, whose frames are what is seen moving; and when
//! memory runs out the kernel ends the biggest program, which may be the
//! window manager itself (and with it everything on the screen). So:
//!
//! | who                 | nice | disk           | ended when memory runs out |
//! |---------------------|------|----------------|----------------------------|
//! | window manager      | −10  | first          | almost never (−900)        |
//! | system's service    |  0   | as any         | almost never (−900)        |
//! | apps                |  0   | as any         | as any (0)                 |
//! | Linux apps' bridge  | +4   | as any         | first (+500), and what it  |
//! |                     |      |                | starts: browsers, their    |
//! |                     |      |                | pages                      |
//! | background work     | +19  | only when idle | as any                     |
//!
//! The window manager's memory is also the last the kernel takes when it
//! runs short (a group of its own, `groups.rs`): swapped out, it would be
//! taken back a page at a time in the middle of its frames.
//!
//! A nice of −10 weighs about nine times 0, so the window manager gets its
//! frame in, but a window manager stuck in a loop still leaves the rest
//! some processor. What a program starts inherits its standing (the
//! bridge's browsers), and a program may lower its own but not raise it.
//!
//! `Standing::apply` runs in the child between `fork` and `exec`, while it
//! is still root: only root may raise a share or lower the score.

use crate::groups;
use crate::log;

/// `ioprio_set`'s numbers (`linux/ioprio.h`), which the libc crate does
/// not name.
const IOPRIO_WHO_PROCESS: libc::c_int = 1;
const IOPRIO_CLASS_SHIFT: libc::c_int = 13;
const IOPRIO_CLASS_BE: libc::c_int = 2;
const IOPRIO_CLASS_IDLE: libc::c_int = 3;

/// The disk's share: a class, and a level within it (0 first, 7 last).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Disk {
    /// As every other program (the kernel's default: best effort, its
    /// level following the nice).
    AsAny,
    /// Best effort, level 0: ahead of every default.
    First,
    /// Only when nobody else is reading or writing.
    WhenIdle,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Standing {
    pub nice: libc::c_int,
    pub disk: Disk,
    /// What `/proc/self/oom_score_adj` is set to, NUL-free, `None` to
    /// leave it: from −1000 (never) to 1000 (first).
    pub memory: Option<&'static [u8]>,
    /// The memory group joined (its `cgroup.procs`), whose memory the
    /// kernel takes last (`groups.rs`); `None` for none.
    pub group: Option<&'static std::ffi::CStr>,
}

pub const WINDOW_MANAGER: Standing = Standing {
    nice: -10,
    disk: Disk::First,
    memory: Some(b"-900"),
    group: Some(groups::JOIN),
};

pub const SERVICE: Standing = Standing {
    nice: 0,
    disk: Disk::AsAny,
    memory: Some(b"-900"),
    group: None,
};

pub const APP: Standing = Standing {
    nice: 0,
    disk: Disk::AsAny,
    memory: None,
    group: None,
};

pub const LINUX_APPS: Standing = Standing {
    nice: 4,
    disk: Disk::AsAny,
    memory: Some(b"500"),
    group: None,
};

pub const BACKGROUND: Standing = Standing {
    nice: 19,
    disk: Disk::WhenIdle,
    memory: None,
    group: None,
};

impl Standing {
    /// Take this standing: the calling process (in a child before `exec`),
    /// or only the calling thread (`setpriority` and `ioprio_set` with 0
    /// act on the thread that calls them). Only async-signal-safe calls,
    /// nothing allocated. A part the kernel refuses is left as it was:
    /// a program is better started with its default share than not at all.
    pub fn apply(&self) {
        // SAFETY: plain syscalls on the calling thread, a NUL-terminated
        // path, and a buffer that lives across the write.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, self.nice);
            let io = match self.disk {
                Disk::AsAny => None,
                Disk::First => Some(IOPRIO_CLASS_BE << IOPRIO_CLASS_SHIFT),
                Disk::WhenIdle => Some(IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT),
            };
            if let Some(io) = io {
                libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, io);
            }
            if let Some(score) = self.memory {
                let fd = libc::open(
                    c"/proc/self/oom_score_adj".as_ptr(),
                    libc::O_WRONLY | libc::O_CLOEXEC,
                );
                if fd >= 0 {
                    libc::write(fd, score.as_ptr().cast(), score.len());
                    libc::close(fd);
                }
            }
        }
        if let Some(procs) = self.group {
            groups::join(procs);
        }
    }
}

/// Run `work` in a thread of its own at the background's standing: for
/// what init does once and nobody waits for (making the swap file, the
/// locale), which then never takes a frame's time or a reader's turn at
/// the disk.
pub fn in_background(name: &str, work: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            BACKGROUND.apply();
            work();
        });
    if let Err(error) = spawned {
        log::warn(&format!("{name}: could not start: {error}"));
    }
}

/// Every disk's request order: BFQ, which serves the program that reads
/// a little and often (a window opening) ahead of one that writes a lot
/// (swap, an install), for disks that spin and USB sticks, whose every
/// seek is slow; mq-deadline for the rest (an SSD, an NVMe drive keeps
/// whatever the kernel chose). Run at the start and for each disk that
/// is added later.
pub fn disk_order(sys_block: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(sys_block) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(order) = order_for(&name, &entry.path()) {
            let _ = std::fs::write(entry.path().join("queue/scheduler"), order);
        }
    }
}

/// The order `disk` (a folder of /sys/block) should have, if one is to be
/// chosen for it.
fn order_for(name: &str, disk: &std::path::Path) -> Option<&'static str> {
    if ["loop", "ram", "zram", "nvme", "dm-", "md"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
    {
        return None;
    }
    let read = |file: &str| std::fs::read_to_string(disk.join(file)).unwrap_or_default();
    let offered = read("queue/scheduler");
    let slow = read("queue/rotational").trim() == "1" || read("removable").trim() == "1";
    let wanted = if slow { "bfq" } else { "mq-deadline" };
    offered
        .split_whitespace()
        .any(|order| order.trim_matches(['[', ']']) == wanted)
        .then_some(wanted)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A /sys/block folder `name` with `files`, apart from every other
    /// test's (they run at once).
    fn disk(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("standing-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("queue")).unwrap();
        for (file, text) in files {
            std::fs::write(dir.join(file), text).unwrap();
        }
        dir
    }

    #[test]
    fn a_spinning_disk_or_a_stick_is_served_by_bfq() {
        let spinning = disk("spinning", &[
            ("queue/scheduler", "[mq-deadline] bfq none\n"),
            ("queue/rotational", "1\n"),
            ("removable", "0\n"),
        ]);
        assert_eq!(order_for("sda", &spinning), Some("bfq"));
        let stick = disk("stick", &[
            ("queue/scheduler", "[mq-deadline] bfq none\n"),
            ("queue/rotational", "0\n"),
            ("removable", "1\n"),
        ]);
        assert_eq!(order_for("sdb", &stick), Some("bfq"));
    }

    #[test]
    fn a_solid_disk_keeps_deadline_and_fast_or_virtual_ones_are_left_alone() {
        let ssd = disk("ssd", &[
            ("queue/scheduler", "[none] mq-deadline bfq\n"),
            ("queue/rotational", "0\n"),
            ("removable", "0\n"),
        ]);
        assert_eq!(order_for("sda", &ssd), Some("mq-deadline"));
        assert_eq!(order_for("nvme0n1", &ssd), None);
        assert_eq!(order_for("zram0", &ssd), None);
    }

    #[test]
    fn an_order_the_kernel_lacks_is_not_asked_for() {
        let old = disk("old", &[
            ("queue/scheduler", "[none]\n"),
            ("queue/rotational", "1\n"),
            ("removable", "0\n"),
        ]);
        assert_eq!(order_for("sda", &old), None);
    }

    #[test]
    fn the_window_manager_goes_first_and_the_bridge_is_ended_first() {
        assert!(WINDOW_MANAGER.nice < APP.nice && APP.nice < LINUX_APPS.nice);
        assert_eq!(WINDOW_MANAGER.memory, Some(&b"-900"[..]));
        assert_eq!(LINUX_APPS.memory, Some(&b"500"[..]));
    }
}

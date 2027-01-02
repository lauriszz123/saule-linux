//! The kernel's own file systems, mounted before anything else runs.

use std::ffi::CString;

struct Mount {
    source: &'static str,
    target: &'static str,
    fstype: &'static str,
    flags: libc::c_ulong,
    options: &'static str,
}

const NOSUID_NODEV_NOEXEC: libc::c_ulong = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;

/// Mounted in this order. `/dev/pts` and `/dev/shm` come after `/dev`,
/// which they live in.
const MOUNTS: &[Mount] = &[
    Mount {
        source: "proc",
        target: "/proc",
        fstype: "proc",
        flags: NOSUID_NODEV_NOEXEC,
        options: "",
    },
    Mount {
        source: "sysfs",
        target: "/sys",
        fstype: "sysfs",
        flags: NOSUID_NODEV_NOEXEC,
        options: "",
    },
    Mount {
        source: "devtmpfs",
        target: "/dev",
        fstype: "devtmpfs",
        flags: libc::MS_NOSUID,
        options: "mode=0755",
    },
    // Pseudo-terminals: a terminal app's shell runs behind one
    // (`Os.spawnPty`). `ptmxmode` opens `/dev/pts/ptmx` to everyone, as the
    // `/dev/ptmx` devtmpfs makes already is.
    Mount {
        source: "devpts",
        target: "/dev/pts",
        fstype: "devpts",
        flags: libc::MS_NOSUID | libc::MS_NOEXEC,
        options: "mode=0620,ptmxmode=0666",
    },
    // Shared memory between programs (`shm_open`): PulseAudio's sound,
    // Qt's and Chromium's buffers, a Flatpak sandbox's own `/dev/shm`. There
    // was none, and such programs fell back, or failed.
    Mount {
        source: "tmpfs",
        target: "/dev/shm",
        fstype: "tmpfs",
        flags: libc::MS_NOSUID | libc::MS_NODEV,
        options: "mode=1777",
    },
    Mount {
        source: "tmpfs",
        target: "/run",
        fstype: "tmpfs",
        flags: libc::MS_NOSUID | libc::MS_NODEV,
        options: "mode=0755",
    },
    Mount {
        source: "tmpfs",
        target: "/tmp",
        fstype: "tmpfs",
        flags: libc::MS_NOSUID | libc::MS_NODEV,
        options: "mode=1777",
    },
];

/// Names programs know what is in `/proc` by: a program's own open files
/// (bash's `<(…)`, with which Chrome's start script reads its options), and
/// what is mounted (Java's file stores, `df`).
const LINKS: &[(&str, &str)] = &[
    ("/proc/self/fd", "/dev/fd"),
    ("/proc/self/fd/0", "/dev/stdin"),
    ("/proc/self/fd/1", "/dev/stdout"),
    ("/proc/self/fd/2", "/dev/stderr"),
    ("/proc/self/mounts", "/etc/mtab"),
];

/// What the kernel leaves open unless told: each Linux system turns these
/// on as it starts, and there is nothing else here that would.
///
/// The first four are about folders everybody writes in (`/tmp`): a link
/// there is followed only by who made it, another's file is not opened in
/// place of a new one, and nobody makes a second name for a file they
/// could not write. The window manager and the reports write there.
///
/// The others keep what the kernel says, and where its own things are in
/// memory, from programs that are not root's.
const SETTINGS: &[(&str, &str)] = &[
    ("fs/protected_symlinks", "1"),
    ("fs/protected_hardlinks", "1"),
    ("fs/protected_fifos", "2"),
    ("fs/protected_regular", "2"),
    ("kernel/dmesg_restrict", "1"),
    ("kernel/kptr_restrict", "1"),
    // A program is traced (a debugger, `strace`) by the one that started
    // it and by root, as in Ubuntu, and not by every other app.
    ("kernel/yama/ptrace_scope", "1"),
    // As many process numbers as there can be, so that one is not soon
    // another program's: who is asking is told by it (`apart.rs`).
    ("kernel/pid_max", "4194304"),
    // As much as Ubuntu allows, which its apps and Windows' games are made
    // for: the pieces of memory a program maps, and the folders it is told
    // of changes in (an editor's project). What is allowed costs nothing.
    ("vm/max_map_count", "1048576"),
    ("fs/inotify/max_user_watches", "524288"),
    ("fs/inotify/max_user_instances", "1024"),
];

/// The most files a program may have open if it asks for more than the
/// usual 1024, as Java, Wine and Electron do; the kernel's own 4096 is few.
const MOST_OPEN: libc::rlim_t = 524_288;

/// Every program started from here on may.
fn allow_open_files(most: libc::rlim_t) {
    let limit = libc::rlimit { rlim_cur: 1024, rlim_max: most };
    // SAFETY: a plain system call with a structure of its own.
    if unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } != 0 {
        crate::log::warn(&format!("could not allow {most} open files: {}", std::io::Error::last_os_error()));
    }
}

fn set_all(at: &std::path::Path) {
    for (name, value) in SETTINGS {
        // Not made where the kernel has no such setting.
        let set = std::fs::OpenOptions::new()
            .write(true)
            .open(at.join(name))
            .and_then(|mut file| std::io::Write::write_all(&mut file, value.as_bytes()));
        if let Err(error) = set {
            crate::log::warn(&format!("could not set {name}: {error}"));
        }
    }
}

pub fn mount_system() {
    for mount in MOUNTS {
        if let Err(error) = mount_one(mount) {
            crate::log::warn(&format!("could not mount {}: {error}", mount.target));
        }
    }
    link_all(std::path::Path::new("/"));
    set_all(std::path::Path::new("/proc/sys"));
    allow_open_files(MOST_OPEN);
}

fn link_all(root: &std::path::Path) {
    for (to, at) in LINKS {
        let at = root.join(at.trim_start_matches('/'));
        if std::fs::symlink_metadata(&at).is_ok() {
            continue;
        }
        if let Err(error) = std::os::unix::fs::symlink(to, &at) {
            crate::log::warn(&format!("could not link {}: {error}", at.display()));
        }
    }
}

fn mount_one(mount: &Mount) -> std::io::Result<()> {
    std::fs::create_dir_all(mount.target)?;

    let source = CString::new(mount.source)?;
    let target = CString::new(mount.target)?;
    let fstype = CString::new(mount.fstype)?;
    let options = CString::new(mount.options)?;

    // SAFETY: every pointer is a NUL-terminated string that lives across the call.
    let result = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            mount.flags,
            options.as_ptr().cast(),
        )
    };

    if result == 0 {
        return Ok(());
    }

    let error = std::io::Error::last_os_error();

    // Already there — the kernel mounts devtmpfs itself on some setups.
    if error.raw_os_error() == Some(libc::EBUSY) {
        return Ok(());
    }

    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_may_ask_for_more_open_files() {
        let mut now = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: plain system calls with structures of the test's own.
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut now) };
        // Not root here: no more than it has.
        allow_open_files(now.rlim_max.min(MOST_OPEN));
        let mut then = now;
        unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut then) };
        assert_eq!((then.rlim_cur, then.rlim_max), (1024.min(now.rlim_max), now.rlim_max.min(MOST_OPEN)));
        let wanted = |name: &str| SETTINGS.iter().any(|(setting, _)| *setting == name);
        assert!(wanted("vm/max_map_count") && wanted("fs/inotify/max_user_watches"));
    }

    /// `bash -c 'cat <(echo x)'` reads `/dev/fd/63`.
    #[test]
    fn a_program_finds_its_open_files_in_dev() {
        let root = std::env::temp_dir().join(format!("saule-links-dev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("dev")).unwrap();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::write(root.join("etc/mtab"), "own").unwrap();
        link_all(&root);
        let open = std::fs::File::open("/proc/self/stat").unwrap();
        let number = std::os::fd::AsRawFd::as_raw_fd(&open).to_string();
        assert!(root.join("dev/fd").join(number).exists());
        assert_eq!(std::fs::read_link(root.join("dev/stderr")).unwrap(), std::path::Path::new("/proc/self/fd/2"));
        assert_eq!(std::fs::read_to_string(root.join("etc/mtab")).unwrap(), "own");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A link another account left in `/tmp` leads nobody else anywhere.
    #[test]
    fn links_and_files_in_tmp_are_their_makers_alone() {
        let root = std::env::temp_dir().join(format!("saule-sys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["fs", "kernel"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for name in ["protected_symlinks", "protected_hardlinks", "protected_fifos", "protected_regular"] {
            std::fs::write(root.join("fs").join(name), "0").unwrap();
        }
        set_all(&root);
        let said = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(said("fs/protected_symlinks"), "1");
        assert_eq!(said("fs/protected_hardlinks"), "1");
        assert_eq!(said("fs/protected_regular"), "2");
        assert!(!root.join("kernel/dmesg_restrict").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Shared memory is there for every program, after the `/dev` it is in.
    #[test]
    fn shared_memory_is_mounted_for_everyone() {
        let at = |target: &str| MOUNTS.iter().position(|mount| mount.target == target);
        let shm = at("/dev/shm").expect("/dev/shm is mounted");
        assert!(shm > at("/dev").unwrap());
        assert_eq!(MOUNTS[shm].fstype, "tmpfs");
        assert_eq!(MOUNTS[shm].options, "mode=1777");
    }
}

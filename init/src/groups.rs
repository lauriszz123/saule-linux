//! Memory the window manager keeps: a group of its own, which the kernel
//! takes memory from last.
//!
//! When memory runs short the kernel takes pages from whoever has not
//! touched theirs lately, and with zram (`swap.rs`) it swaps a program's
//! own memory out readily. That suits a web page, whose untouched memory
//! stays untouched. It does not suit the window manager: an interpreter's
//! collector goes through all of its objects now and then, and each page
//! of them that was swapped out is taken back, one at a time, in the
//! middle of a frame. A report from the tablet had 119 MB of the window
//! manager's in zram under a web page, and its frames waiting on it.
//!
//! So the window manager runs in a memory group ([`GROUP`]) whose memory
//! up to [`KEPT`] the kernel takes only once nothing else can give any
//! (`memory.low`). What is above it, it may take as from anyone. Apps are
//! init's children (`launcher.rs`), not the window manager's: they are in
//! no group, and give their memory first.
//!
//! The groups are cgroup v2's, mounted at `/sys/fs/cgroup`. A kernel built
//! without them (`CONFIG_MEMCG`) leaves the window manager as any other
//! program, and says so in init's log.

use std::ffi::CStr;
use std::fs;
use std::path::Path;

use crate::log;

const ROOT: &str = "/sys/fs/cgroup";

/// The window manager's group, in `ROOT`; and the file a process writes
/// `0` to to join it.
const NAME: &str = "window-manager";
pub const JOIN: &CStr = c"/sys/fs/cgroup/window-manager/cgroup.procs";

/// How much of the window manager's memory is kept, in bytes: what it
/// holds on the tablet with every panel and the switcher opened, with
/// room to spare.
pub const KEPT: u64 = 256 * 1024 * 1024;

/// Mount the groups and make the window manager's. Before the session
/// starts.
pub fn start() {
    if let Err(error) = make(Path::new(ROOT)) {
        log::warn(&format!("memory groups: {error}; the window manager's memory is not kept"));
    }
}

fn make(root: &Path) -> std::io::Result<()> {
    mount(root)?;
    // The memory controller, for the groups under the root.
    fs::write(root.join("cgroup.subtree_control"), "+memory")?;
    let group = root.join(NAME);
    match fs::create_dir(&group) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    fs::write(group.join("memory.low"), KEPT.to_string())?;
    log::info(&format!("memory groups: the window manager's first {} MB kept", KEPT / 1024 / 1024));
    Ok(())
}

fn mount(root: &Path) -> std::io::Result<()> {
    if root.join("cgroup.controllers").exists() {
        return Ok(());
    }
    fs::create_dir_all(root)?;
    let target = std::ffi::CString::new(root.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let flags = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
    // SAFETY: NUL-terminated strings that live across the call.
    let done = unsafe {
        libc::mount(
            c"cgroup2".as_ptr(),
            target.as_ptr(),
            c"cgroup2".as_ptr(),
            flags,
            std::ptr::null(),
        )
    };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Join the group `procs` names (its `cgroup.procs`): the calling process,
/// in a child before `exec`. Only async-signal-safe calls. A group that is
/// not there is left: the program runs as any other.
pub fn join(procs: &CStr) {
    // SAFETY: a NUL-terminated path, and a buffer that lives across the
    // write.
    unsafe {
        let fd = libc::open(procs.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
        if fd >= 0 {
            libc::write(fd, b"0".as_ptr().cast(), 1);
            libc::close(fd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_managers_group_is_made_with_its_memory_kept() {
        let root = std::env::temp_dir().join(format!("saule-groups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // Mounted already: the kernel's files are there.
        fs::write(root.join("cgroup.controllers"), "cpu memory\n").unwrap();
        make(&root).unwrap();
        assert_eq!(fs::read_to_string(root.join("cgroup.subtree_control")).unwrap(), "+memory");
        let kept = fs::read_to_string(root.join("window-manager/memory.low")).unwrap();
        assert_eq!(kept, KEPT.to_string());
        // Made again (init started anew in the same boot): as it was.
        make(&root).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_group_joined_is_the_one_made() {
        assert_eq!(JOIN.to_str().unwrap(), format!("{ROOT}/{NAME}/cgroup.procs"));
    }
}

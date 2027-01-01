//! What is asked of the kernel and of `mke2fs`.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The `ioctl` that has the kernel read a disk's partition table again
/// (`BLKRRPART` in `<linux/fs.h>`, which the libc crate doesn't name).
const BLKRRPART: libc::Ioctl = 0x125F;

/// Have the kernel read the partition table of the disk `file` is open on.
/// It doesn't while something has one of the partitions open, if only to
/// look what is on it: asked again for up to ten seconds.
pub fn reread_partitions(file: &File) -> io::Result<()> {
    while_busy(|| {
        // SAFETY: an ioctl with no argument, on a file opened by the caller.
        done(unsafe { libc::ioctl(file.as_raw_fd(), BLKRRPART) })
    })
    .map_err(|e| named("reading the table of", Path::new("the disk"), e))
}

/// `ask` again every tenth of a second while the answer is that something
/// is in use, a hundred times at most.
fn while_busy(mut ask: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    for _ in 1..100 {
        match ask() {
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => std::thread::sleep(Duration::from_millis(100)),
            answer => return answer,
        }
    }
    ask()
}

/// Wait for `path` to exist: the kernel makes a partition's device a
/// moment after it has read the table.
pub fn wait_for(path: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "The disk's new partition {} did not appear.",
                path.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// A file system mounted for as long as this lives.
pub struct Mounted {
    at: PathBuf,
    /// Mounted before this, read only, by somebody else: made writable
    /// for as long as this lives, and read only again after.
    borrowed: bool,
}

/// Held by whatever writes to the running system's own partition, one at a
/// time: it is made writable for each and read only again after.
pub fn alone() -> io::Result<File> {
    let file = File::create("/run/saule/install.lock")?;
    // SAFETY: a plain system call on an open file, closed with it.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(file)
}

/// How every file system here is mounted, but for whether it is written.
const MOUNT_FLAGS: libc::c_ulong = libc::MS_NOATIME | libc::MS_NOSUID | libc::MS_NODEV;

impl Mounted {
    /// Mount the ext file system on `device` at `at`, made if it isn't
    /// there.
    pub fn new(device: &Path, at: &Path, read_only: bool) -> io::Result<Mounted> {
        // The kernel's ext4 driver reads ext2 as well.
        Mounted::of_type(device, at, "ext4", read_only)
    }

    /// The FAT file system on `device` (an EFI system partition), to be
    /// written to, at `at`.
    pub fn fat(device: &Path, at: &Path) -> io::Result<Mounted> {
        Mounted::of_type(device, at, "vfat", false)
    }

    fn of_type(device: &Path, at: &Path, kind: &str, read_only: bool) -> io::Result<Mounted> {
        fs::create_dir_all(at)?;
        let source = CString::new(device.as_os_str().as_encoded_bytes())?;
        let target = CString::new(at.as_os_str().as_encoded_bytes())?;
        let fstype = CString::new(kind)?;
        let mut flags = MOUNT_FLAGS;
        if read_only {
            flags |= libc::MS_RDONLY;
        }

        // SAFETY: NUL-terminated strings that outlive the call.
        while_busy(|| done(unsafe {
            libc::mount(source.as_ptr(), target.as_ptr(), fstype.as_ptr(), flags, std::ptr::null())
        }))
        .map_err(|e| named("mounting", device, e))?;
        Ok(Mounted {
            at: at.to_path_buf(),
            borrowed: false,
        })
    }

    /// The ext file system on `device`, to be written to: mounted at `at`,
    /// or, where it is mounted read only already (init keeps the system's
    /// partition so, for the apps on it: ../init/src/disk.rs), made
    /// writable where it is. One file system can't be mounted both ways
    /// at once.
    pub fn writable(device: &Path, at: &Path) -> io::Result<Mounted> {
        let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
        let Some(there) = mounted_at(&mounts, device) else {
            return Mounted::new(device, at, false);
        };
        remount(&there, false)?;
        Ok(Mounted {
            at: there,
            borrowed: true,
        })
    }

    pub fn path(&self) -> &Path {
        &self.at
    }

    /// Write everything out and let go of it, saying so if that fails:
    /// what was copied isn't on the disk until this returns.
    pub fn unmount(self) -> io::Result<()> {
        let result = self.release();
        std::mem::forget(self);
        result
    }

    fn release(&self) -> io::Result<()> {
        if self.borrowed {
            // SAFETY: a plain system call.
            unsafe { libc::sync() };
            return remount(&self.at, true);
        }
        let target = CString::new(self.at.as_os_str().as_encoded_bytes())?;
        // SAFETY: plain system calls with a NUL-terminated path.
        unsafe { libc::sync() };
        while_busy(|| done(unsafe { libc::umount2(target.as_ptr(), 0) }))
            .map_err(|e| named("unmounting", &self.at, e))
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// Change whether the file system mounted at `at` is written to.
fn remount(at: &Path, read_only: bool) -> io::Result<()> {
    let target = CString::new(at.as_os_str().as_encoded_bytes())?;
    let mut flags = libc::MS_REMOUNT | MOUNT_FLAGS;
    if read_only {
        flags |= libc::MS_RDONLY;
    }
    // SAFETY: a NUL-terminated string that outlives the call.
    while_busy(|| done(unsafe {
        libc::mount(std::ptr::null(), target.as_ptr(), std::ptr::null(), flags, std::ptr::null())
    }))
    .map_err(|e| named("mounting again", at, e))
}

/// A system call's answer.
fn done(result: libc::c_int) -> io::Result<()> {
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// `error` as it is, its number being what the person is told by
/// (`target.rs`); what it was about, for the log.
fn named(doing: &str, at: &Path, error: io::Error) -> io::Error {
    eprintln!("saule-install: {doing} {}: {error}", at.display());
    error
}

/// Where `device` is mounted, as `mounts` (`/proc/mounts`) has it.
fn mounted_at(mounts: &str, device: &Path) -> Option<PathBuf> {
    mounts.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (source, at) = (words.next()?, words.next()?);
        (Path::new(source) == device).then(|| PathBuf::from(at))
    })
}

/// Whether anything on the disk called `name` is mounted: the disk itself
/// or one of its partitions.
pub fn in_use(name: &str) -> bool {
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    mounts_use(&mounts, name)
}

fn mounts_use(mounts: &str, name: &str) -> bool {
    let whole = format!("/dev/{name}");
    mounts
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .any(|device| match device.strip_prefix(whole.as_str()) {
            Some(rest) => {
                let rest = rest.strip_prefix('p').unwrap_or(rest);
                rest.bytes().all(|b| b.is_ascii_digit())
            }
            None => false,
        })
}

/// `mke2fs`: where the image keeps it, or the build machine's.
fn mke2fs() -> Command {
    for path in ["/sbin/mke2fs", "/usr/sbin/mke2fs"] {
        if Path::new(path).exists() {
            return Command::new(path);
        }
    }
    Command::new("mke2fs")
}

/// What a file system is made for.
pub enum Format<'a> {
    /// The system: ext2, which GRUB reads whatever the tools' version, and
    /// which is written once and only read after. When `from` is given
    /// the file system is made already holding that folder's files, which
    /// needs no mounting, and so no root: how the build machine fills a
    /// stick's image.
    System { from: Option<&'a Path> },
    /// `/data`: ext4 with a journal, as init makes it.
    Data,
}

/// Make a file system labelled `label` on `target`: a partition's device,
/// or with `within` a disk or image and the place in it (byte offset and
/// length).
pub fn format(
    target: &Path,
    within: Option<(u64, u64)>,
    label: &str,
    format: Format,
) -> io::Result<()> {
    let mut command = mke2fs();
    command.args(["-q", "-F", "-L", label]);

    let mut extended = Vec::new();
    match format {
        Format::System { from } => {
            command.args(["-t", "ext2", "-m", "0"]);
            if let Some(from) = from {
                command.arg("-d").arg(from);
            }
        }
        Format::Data => {
            // One inode per 64 KB: a quarter of the default, whose tables
            // would cost a 250 GB disk 4 GB, and room still for the
            // command-line tools (some 31,000 files in 1.2 GB) and the
            // small files of settings and source code, which one per
            // megabyte (7,680 on an 8 GB disk) ran out of. The tables and
            // the journal are zeroed by the kernel once the file system
            // is in use, not now: the disk is ready at once.
            command.args(["-t", "ext4", "-m", "1", "-i", "65536"]);
            extended.push("lazy_itable_init=1,lazy_journal_init=1".to_string());
        }
    }
    if let Some((offset, _)) = within {
        extended.push(format!("offset={offset}"));
    }
    if !extended.is_empty() {
        command.arg("-E").arg(extended.join(","));
    }

    command.arg(target);
    if let Some((_, bytes)) = within {
        command.arg(format!("{}k", bytes / 1024));
    }

    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().last().unwrap_or("").trim();
        return Err(io::Error::other(format!(
            "The disk could not be formatted ({said})."
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_in_use_is_asked_for_again() {
        let mut asked = 0;
        let done = while_busy(|| {
            asked += 1;
            if asked < 3 { Err(io::Error::from_raw_os_error(libc::EBUSY)) } else { Ok(()) }
        });
        assert!(done.is_ok() && asked == 3);
        let mut asked = 0;
        let refused = while_busy(|| {
            asked += 1;
            Err(io::Error::from_raw_os_error(libc::EIO))
        });
        assert!(refused.is_err() && asked == 1);
    }

    const MOUNTS: &str = "\
proc /proc proc rw 0 0
/dev/sda2 /data ext4 rw 0 0
/dev/nvme0n1p1 /mnt ext4 rw 0 0
";

    #[test]
    fn a_device_is_found_where_it_is_mounted() {
        assert_eq!(
            mounted_at(MOUNTS, Path::new("/dev/sda2")),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(mounted_at(MOUNTS, Path::new("/dev/sda1")), None);
        assert_eq!(mounted_at(MOUNTS, Path::new("/dev/sda")), None);
    }

    #[test]
    fn a_disk_is_in_use_when_any_of_it_is_mounted() {
        assert!(mounts_use(MOUNTS, "sda"));
        assert!(mounts_use(MOUNTS, "nvme0n1"));
        assert!(!mounts_use(MOUNTS, "sdb"));
        // `sd` is not `sda`, and `nvme0n` not `nvme0n1`.
        assert!(!mounts_use(MOUNTS, "sd"));
        assert!(!mounts_use("/dev/sdab1 /x ext4 rw 0 0\n", "sda"));
    }
}

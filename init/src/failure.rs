//! What went wrong, kept where it can be read on another computer.
//!
//! When the session keeps failing, init gives up on it and the machine
//! powers off, and what it printed was only in memory. Before that, it is
//! written to `saule-failure.txt` on the FAT partition labelled
//! `SAULE-EFI`: the stick's partition for UEFI, or an installed disk's,
//! the one file system on either that Windows and a Mac can read. In it:
//! the kernel's options, the screens Linux has (`/sys/class/drm`), what
//! the session printed (`/run/saule/session.log` and the one before) and
//! the kernel's log.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::{log, output};

const LABEL: &[u8; 11] = b"SAULE-EFI  ";
const WHERE: &str = "/run/saule/efi";
const NAME: &str = "saule-failure.txt";

/// Write what went wrong to the first `SAULE-EFI` partition. Says on the
/// console where it went, or that it could not be written, and returns
/// whether it was.
pub fn keep() -> bool {
    let Some(device) = partition() else {
        log::warn("no SAULE-EFI partition to write what went wrong to");
        return false;
    };
    match write_to(&device) {
        Ok(()) => {
            log::warn(&format!(
                "what went wrong is on the USB drive, in {NAME} (read it on another computer)"
            ));
            true
        }
        Err(error) => {
            log::warn(&format!("could not write {NAME} to {}: {error}", device.display()));
            false
        }
    }
}

/// The end of what the session, init and the kernel said: a screenful, to
/// be read where it happened.
pub fn details() -> String {
    let mut text = String::new();
    for (title, body, lines) in [
        ("The kernel", kernel_log(), 12),
        ("The system", read(log::KEPT), 14),
        ("The session", read(output::KEPT), 18),
    ] {
        let all: Vec<&str> = body.trim_end().lines().collect();
        let last = &all[all.len().saturating_sub(lines)..];
        text.push_str(&format!("==== {title}\n{}\n", last.join("\n")));
    }
    text
}

/// From now on, a panic in any of init's threads is said in the kernel's
/// log, with the thread and the place, before it ends init (and with it
/// the machine: init is built to abort on one). Through `/dev/kmsg`
/// alone, which takes none of init's own locks: the thread may hold one.
/// The kernel's log is in the serial console, a report and
/// `saule-failure.txt`.
pub fn say_panics() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed");
        let line = format!("<2>init: panic in thread {name}: {info}\n");
        if let Ok(mut kmsg) = fs::OpenOptions::new().write(true).open("/dev/kmsg") {
            let _ = kmsg.write_all(line.as_bytes());
        }
    }));
}

/// The first partition with a FAT32 file system labelled `SAULE-EFI`.
fn partition() -> Option<PathBuf> {
    let mut names: Vec<String> = fs::read_dir("/sys/class/block")
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.starts_with("loop") && !n.starts_with("ram"))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|n| Path::new("/dev").join(n))
        .find(|device| fat_labelled(device))
}

/// Whether `device` starts with a FAT32 boot sector labelled `SAULE-EFI`.
fn fat_labelled(device: &Path) -> bool {
    let mut sector = [0u8; 512];
    let read = File::open(device).and_then(|mut f| {
        f.seek(SeekFrom::Start(0))?;
        f.read_exact(&mut sector)
    });
    read.is_ok() && label_in(&sector)
}

/// A FAT32 boot sector's file system type says so, and its label is ours.
fn label_in(sector: &[u8; 512]) -> bool {
    &sector[0x52..0x5A] == b"FAT32   " && &sector[0x47..0x52] == LABEL
}

fn write_to(device: &Path) -> std::io::Result<()> {
    fs::create_dir_all(WHERE)?;
    let source = std::ffi::CString::new(device.as_os_str().as_encoded_bytes())?;
    let target = std::ffi::CString::new(WHERE)?;
    let fstype = std::ffi::CString::new("vfat")?;
    // SAFETY: NUL-terminated strings that outlive the call.
    let mounted = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            libc::MS_NOATIME | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            std::ptr::null(),
        )
    };
    if mounted != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let written = (|| {
        let mut file = File::create(Path::new(WHERE).join(NAME))?;
        file.write_all(text().as_bytes())?;
        file.sync_all()
    })();
    // SAFETY: a plain system call with a NUL-terminated path.
    unsafe {
        libc::umount2(target.as_ptr(), 0);
    }
    written
}

/// The report: a heading for each part, Windows' line ends.
fn text() -> String {
    let mut parts = String::new();
    let mut part = |title: &str, body: String| {
        parts.push_str(&format!("==== {title}\n{}\n\n", body.trim_end()));
    };
    part("Kernel options", read("/proc/cmdline"));
    part("Screens (/sys/class/drm)", listing("/sys/class/drm"));
    part("Devices drawn on (/dev/dri)", listing("/dev/dri"));
    part("What the session printed before", read(&format!("{}.old", output::KEPT)));
    part("What the session printed", read(output::KEPT));
    part("The kernel's log", kernel_log());
    parts.replace('\n', "\r\n")
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| format!("({e})"))
}

fn listing(folder: &str) -> String {
    match fs::read_dir(folder) {
        Ok(entries) => {
            let mut names: Vec<String> =
                entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            if names.is_empty() { "(empty)".into() } else { names.join("\n") }
        }
        Err(e) => format!("({e})"),
    }
}

/// Everything in the kernel's log buffer, without its colour codes.
pub fn kernel_log() -> String {
    // SAFETY: SYSLOG_ACTION_SIZE_BUFFER (10) only returns a size.
    let size = unsafe { libc::klogctl(10, std::ptr::null_mut(), 0) };
    if size <= 0 {
        return "(the kernel's log could not be read)".into();
    }
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: SYSLOG_ACTION_READ_ALL (3) fills at most `size` bytes of
    // the buffer, which is that long.
    let read = unsafe { libc::klogctl(3, buffer.as_mut_ptr().cast(), size) };
    if read <= 0 {
        return "(the kernel's log could not be read)".into();
    }
    buffer.truncate(read as usize);
    String::from_utf8_lossy(&buffer).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sector(kind: &[u8; 8], label: &[u8; 11]) -> [u8; 512] {
        let mut sector = [0u8; 512];
        sector[0x47..0x52].copy_from_slice(label);
        sector[0x52..0x5A].copy_from_slice(kind);
        sector
    }

    #[test]
    fn only_a_fat32_partition_labelled_saule_efi_is_written_to() {
        assert!(label_in(&sector(b"FAT32   ", b"SAULE-EFI  ")));
        assert!(!label_in(&sector(b"FAT32   ", b"NO NAME    ")));
        assert!(!label_in(&sector(b"FAT16   ", b"SAULE-EFI  ")));
    }
}

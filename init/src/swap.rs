//! Room beyond the memory there is: swap.
//!
//! A netbook has 1 GB, and a web page as YouTube's wants more than what is
//! left of it: without swap the kernel killed the browser's page. So:
//!
//! 1. **zram**, swap kept compressed in memory itself (lz4), as big as the
//!    memory: what is swapped out takes about a third of its room, and
//!    comes back at once. Used first (priority [`ZRAM_PRIORITY`]); on a
//!    stick too, with no disk.
//! 2. **a file on the data disk** ([`FILE`], [`FILE_SIZE`]), where there is
//!    one: made once, in the background, at the first start; used once
//!    zram is full, and let go of before the disk is.
//!
//! With zram the kernel is asked to swap readily (`swappiness` 180, out
//! of 200): a program's untouched memory is compressed rather than the
//! files it read being forgotten, since reading those again is a seek on
//! the netbook's spinning disk or a USB stick, and taking a page back out
//! of zram is a few microseconds. Without zram, 100. It reads back only
//! the page asked for (`page-cluster` 0): reading ahead pays for a disk,
//! not for memory, where it only decompresses what nobody wanted. It
//! keeps more memory free for what cannot wait for any
//! (`min_free_kbytes`): the Wi-Fi driver, short of it under a web page's
//! weight, dropped what it was receiving. And it frees memory in steady
//! steps rather than in bursts after each shortage (`watermark_boost_factor`
//! 0, `watermark_scale_factor` 125): a burst is kswapd taking one of the
//! netbook's two threads away at once, in the middle of a frame.

use std::ffi::CString;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::log;

const ZRAM: &str = "/dev/zram0";
const ZRAM_SYS: &str = "/sys/block/zram0";
const ZRAM_PRIORITY: i32 = 100;

pub const FILE: &str = "/data/system/swapfile";
const FILE_SIZE: u64 = 1 << 30;
const FILE_PRIORITY: i32 = 10;

const PAGE: usize = 4096;

const LRU_GEN_MIN_TTL: &str = "/sys/kernel/mm/lru_gen/min_ttl_ms";
/// How long a page that was used is kept in memory however short it runs.
const MIN_TTL_MS: u32 = 1000;

/// What the kernel keeps free for allocations that cannot wait, in KB.
const MIN_FREE_KB: u32 = 16384;

/// `swapon`'s flags (`linux/swap.h`), which the libc crate does not name:
/// a priority is given, and its bits.
const SWAP_FLAG_PREFER: i32 = 0x8000;
const SWAP_FLAG_PRIO_MASK: i32 = 0x7fff;

/// zram now, and the file on the data disk in the background (made the
/// first time).
pub fn start() {
    let compressed = match zram() {
        Ok(()) => true,
        Err(error) => {
            log::warn(&format!("swap: no compressed swap in memory: {error}"));
            false
        }
    };
    let swappiness = if compressed { "180" } else { "100" };
    let _ = fs::write("/proc/sys/vm/swappiness", swappiness);
    let _ = fs::write("/proc/sys/vm/watermark_boost_factor", "0");
    let _ = fs::write("/proc/sys/vm/watermark_scale_factor", "125");
    let _ = fs::write("/proc/sys/vm/page-cluster", "0");
    let _ = fs::write("/proc/sys/vm/min_free_kbytes", MIN_FREE_KB.to_string());
    // The multi-generational LRU (config/kernel.config) keeps what was
    // used in the last second: short of memory past that, a program is
    // ended (the bridge's first, `standing.rs`), not every program left
    // waiting on swap for minutes.
    let _ = fs::write(LRU_GEN_MIN_TTL, MIN_TTL_MS.to_string());
    if crate::storage::mounted() {
        // Writing a gigabyte the first time: never ahead of a program
        // reading what it needs to open.
        crate::standing::in_background("swap file", || {
            if let Err(error) = file() {
                log::warn(&format!("swap: no swap file on the disk: {error}"));
            }
        });
    }
}

fn zram() -> std::io::Result<()> {
    let sys = Path::new(ZRAM_SYS);
    if !sys.exists() {
        return Err(std::io::Error::other("no zram in this kernel"));
    }
    let _ = fs::write(sys.join("comp_algorithm"), "lz4");
    let bytes = memory().unwrap_or(1 << 30);
    fs::write(sys.join("disksize"), bytes.to_string())?;
    write_header(Path::new(ZRAM), bytes)?;
    on(Path::new(ZRAM), ZRAM_PRIORITY)?;
    log::info(&format!("swap: {} MB compressed in memory", bytes >> 20));
    Ok(())
}

/// The swap file, made where it is not there (or is not whole), and on.
fn file() -> std::io::Result<()> {
    let path = Path::new(FILE);
    let whole = fs::metadata(path).is_ok_and(|m| m.len() == FILE_SIZE);
    if !whole {
        // Room for it, and as much again to spare.
        if free_on("/data").is_some_and(|free| free < 2 * FILE_SIZE) {
            return Err(std::io::Error::other("the data disk has no room for it"));
        }
        let mut out = fs::File::create(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        // Written, not left sparse: swap may not be put where there is a
        // hole.
        let zeros = vec![0u8; 1 << 20];
        for _ in 0..(FILE_SIZE >> 20) {
            out.write_all(&zeros)?;
        }
        out.sync_all()?;
        drop(out);
        write_header(path, FILE_SIZE)?;
    }
    on(path, FILE_PRIORITY)?;
    log::info(&format!("swap: {} MB on the data disk", FILE_SIZE >> 20));
    Ok(())
}

/// Let go of the swap file, before the data disk is: it cannot be
/// unmounted while the file is in use.
pub fn stop() {
    if let Ok(path) = CString::new(FILE) {
        // SAFETY: a NUL-terminated path.
        unsafe { libc::swapoff(path.as_ptr()) };
    }
}

/// How much memory there is, from /proc/meminfo.
fn memory() -> Option<u64> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

fn free_on(path: &str) -> Option<u64> {
    let at = CString::new(path).ok()?;
    // SAFETY: statvfs is plain data, filled by the call.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a valid statvfs.
    if unsafe { libc::statvfs(at.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some(stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// The swap header `mkswap` writes, for a swap area of `bytes`: its first
/// page, with the version, its last page and the signature at the page's
/// end.
fn header(bytes: u64) -> Vec<u8> {
    let mut page = vec![0u8; PAGE];
    let last_page = (bytes / PAGE as u64).saturating_sub(1) as u32;
    page[1024..1028].copy_from_slice(&1u32.to_ne_bytes());
    page[1028..1032].copy_from_slice(&last_page.to_ne_bytes());
    // No bad pages; a uuid of zeros; no name.
    page[PAGE - 10..].copy_from_slice(b"SWAPSPACE2");
    page
}

fn write_header(path: &Path, bytes: u64) -> std::io::Result<()> {
    let mut out = fs::OpenOptions::new().write(true).open(path)?;
    out.write_all(&header(bytes))?;
    out.sync_all()
}

fn on(path: &Path, priority: i32) -> std::io::Result<()> {
    let at = CString::new(path.as_os_str().as_bytes())?;
    let flags = SWAP_FLAG_PREFER | (priority & SWAP_FLAG_PRIO_MASK);
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::swapon(at.as_ptr(), flags) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_is_mkswaps() {
        let page = header(1 << 30);
        assert_eq!(&page[PAGE - 10..], b"SWAPSPACE2");
        assert_eq!(u32::from_ne_bytes(page[1024..1028].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_ne_bytes(page[1028..1032].try_into().unwrap()),
            (1 << 30) / 4096 - 1
        );
    }
}

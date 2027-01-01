//! What is about to be written over another system's lists, kept on the
//! disk until it is: a power cut then costs nothing but starting the stick
//! again.
//!
//! NTFS stays readable with any of its records old and any new (`ntfs.rs`),
//! but a disk of 512-byte sectors may stop between the two halves of one
//! record, and that file would be lost. So all of it is written first to
//! where nothing is, past the end the file system will have. The next look
//! at the disk ([`finish`]) finds it and writes it again, if, and only if,
//! every sector is still what it was before or what it was to become. Once
//! Windows has started and written anything of its own, one of them is
//! neither, and it is left alone.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use crate::gpt::crc32;
use crate::held::{Held, BLOCK};
use crate::layout::{Partition, SECTOR};

const MAGIC: &[u8; 16] = b"SAULE-REDO-0001\n";
/// The header is in the last of the partition's blocks that are free,
/// among this many from its end.
const LOOKED_AT: u64 = 16384;
const SECTORS: usize = (BLOCK / SECTOR) as usize;

/// Where the header is, to be cleared when all is done.
pub struct Redo {
    header: u64,
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Keep what is `held` on the disk, at blocks past `end` that are free.
/// None where there is no such room: the order of the writes has to do.
pub fn keep(disk: &File, place: Partition, held: &Held, end: u64) -> io::Result<Option<Redo>> {
    let start = place.start * SECTOR;
    // A block: its number, the sums of its sectors as they are, and what
    // it is to be: one byte over and over, or all of it.
    let mut kept = Vec::new();
    for block in held.held() {
        let bytes = held.bytes(block).unwrap_or_default();
        let mut now = vec![0u8; bytes.len()];
        disk.read_exact_at(&mut now, start + block * BLOCK)?;
        put_u64(&mut kept, block);
        for i in 0..SECTORS {
            let sector = now.get(i * SECTOR as usize..(i + 1) * SECTOR as usize).unwrap_or(&[]);
            kept.extend_from_slice(&crc32(sector).to_le_bytes());
        }
        let filled = bytes.iter().all(|&b| b == bytes[0]);
        kept.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        kept.extend_from_slice(&[u8::from(filled), bytes[0], 0, 0]);
        if !filled {
            kept.extend_from_slice(&bytes);
        }
    }

    let last = held.length() / BLOCK;
    let first = end.div_ceil(BLOCK);
    let Some(header) = (first.max(last.saturating_sub(LOOKED_AT))..last).rev().find(|&block| held.untouched(block)) else {
        return Ok(None);
    };
    let blocks = (kept.len() as u64).div_ceil(BLOCK);
    let mut run = 0;
    let found = (first..header).find(|&block| {
        run = if held.untouched(block) { run + 1 } else { 0 };
        run == blocks
    });
    let Some(at) = found.map(|block| block + 1 - blocks) else {
        return Ok(None);
    };

    disk.write_all_at(&kept, start + at * BLOCK)?;
    disk.sync_all()?;
    let mut top = MAGIC.to_vec();
    put_u64(&mut top, at);
    put_u64(&mut top, kept.len() as u64);
    top.extend_from_slice(&crc32(&kept).to_le_bytes());
    // Which partition it is of: another's might be found after a change.
    put_u64(&mut top, place.start);
    let sum = crc32(&top);
    top.extend_from_slice(&sum.to_le_bytes());
    top.resize(BLOCK as usize, 0);
    disk.write_all_at(&top, start + header * BLOCK)?;
    disk.sync_all()?;
    Ok(Some(Redo { header }))
}

impl Redo {
    /// All is in place: nothing is to be done again.
    pub fn done(self, disk: &File, place: Partition) -> io::Result<()> {
        disk.write_all_at(&[0; BLOCK as usize], place.start * SECTOR + self.header * BLOCK)?;
        disk.sync_all()
    }
}

/// Finish what a power cut stopped in the partition `place`. Whether there
/// was anything.
pub fn finish(disk: &File, place: Partition) -> io::Result<bool> {
    let start = place.start * SECTOR;
    let last = place.sectors * SECTOR / BLOCK;
    let from = last.saturating_sub(LOOKED_AT);
    let mut end = vec![0u8; ((last - from) * BLOCK) as usize];
    disk.read_exact_at(&mut end, start + from * BLOCK)?;
    let Some((header, kept)) = (from..last).rev().find_map(|block| {
        let top = &end[((block - from) * BLOCK) as usize..][..BLOCK as usize];
        if !top.starts_with(MAGIC) || crc32(&top[..44]) != u32_at(top, 44)? || u64_at(top, 36)? != place.start {
            return None;
        }
        let (at, length) = (u64_at(top, 16)?, u64_at(top, 24)?);
        if at.checked_add(length.div_ceil(BLOCK))? > last || length > 4 << 30 {
            return None;
        }
        let mut kept = vec![0u8; length as usize];
        disk.read_exact_at(&mut kept, start + at * BLOCK).ok()?;
        (crc32(&kept) == u32_at(top, 32)?).then_some((block, kept))
    }) else {
        return Ok(false);
    };

    let mut writes = Vec::new();
    let mut at = 0;
    while at < kept.len() {
        let Some((block, bytes, sums, next)) = one(&kept, at) else {
            return Ok(false);
        };
        let mut now = vec![0u8; bytes.len()];
        disk.read_exact_at(&mut now, start + block * BLOCK)?;
        for (i, sector) in now.chunks(SECTOR as usize).enumerate() {
            let new = &bytes[i * SECTOR as usize..][..sector.len()];
            // The volume's mark, set before the rest, is in one that is
            // to be written in any case.
            if sector != new && crc32(sector) != sums[i] && !only_marked(sector, sums[i]) {
                return Ok(false);
            }
        }
        writes.push((block, bytes));
        at = next;
    }
    // The first block last, as it was to be.
    writes.sort_by_key(|(block, _)| *block == 0);
    for (block, bytes) in &writes {
        if *block == 0 {
            disk.sync_all()?;
        }
        disk.write_all_at(bytes, start + block * BLOCK)?;
    }
    disk.sync_all()?;
    Redo { header }.done(disk, place)?;
    Ok(true)
}

/// Whether `sector` is the one whose sum is `sum` but for the mark that
/// has Windows check the disk (`ntfs::put` sets it first).
fn only_marked(sector: &[u8], sum: u32) -> bool {
    let mut before = sector.to_vec();
    (0..sector.len()).any(|i| {
        if before[i] & 1 == 0 {
            return false;
        }
        before[i] &= !1;
        let same = crc32(&before) == sum;
        before[i] |= 1;
        same
    })
}

/// One block of what is kept, from `at`, and where the next is.
#[allow(clippy::type_complexity)]
fn one(kept: &[u8], at: usize) -> Option<(u64, Vec<u8>, Vec<u32>, usize)> {
    let block = u64_at(kept, at)?;
    let sums = (0..SECTORS).map(|i| u32_at(kept, at + 8 + i * 4)).collect::<Option<Vec<_>>>()?;
    let rest = at + 8 + SECTORS * 4;
    let length = u32_at(kept, rest)? as usize;
    if length > BLOCK as usize {
        return None;
    }
    let data = rest + 8;
    if *kept.get(rest + 4)? == 1 {
        return Some((block, vec![*kept.get(rest + 5)?; length], sums, data));
    }
    Some((block, kept.get(data..data + length)?.to_vec(), sums, data + length))
}

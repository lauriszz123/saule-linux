//! Linux's usual file system, by `resize2fs`.
//!
//! The lists it changes in place depend on one another, and a check of
//! them half written would have to guess. But the file system has a way to
//! change many blocks at once or not at all: its journal. What is held is
//! written there first (`journal.rs`), as the system there would write it,
//! and one sector makes it count. From then on whoever finds the disk,
//! that system as it starts or its checker, finishes the writing.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use super::journal::{crc32c, Journal};
use super::{refuse, run_with_steps, said, tool, NOT_CHANGED, OTHER_KIND, Stage};
use crate::held::{Free, Held, BLOCK};
use crate::layout::{Partition, SECTOR};

const RUNNING: &str = "The other system was not shut down properly. Start it, shut it down, then try again.";
const ERRORS: &str = "The other system's disk has errors. Start it and have it check its disk, then try again.";

/// The superblock: 1 KB from the start.
const SUPER_AT: usize = 1024;
const HAS_JOURNAL: u32 = 0x4;
const NEEDS_RECOVERY: u32 = 0x4;
const JOURNAL_ELSEWHERE: u32 = 0x8;
const MULTIPLE_MOUNTS: u32 = 0x100;
const LISTS_APART: u32 = 0x10;
const WIDE: u32 = 0x80;
const SUMS: u32 = 0x400;

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn le16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

/// The file system's first block, with the superblock in it.
fn first_block(disk: &File, place: Partition) -> io::Result<Vec<u8>> {
    let mut block = vec![0u8; BLOCK as usize];
    disk.read_exact_at(&mut block, place.start * SECTOR)?;
    Ok(block)
}

/// Mark in `block` whether the journal has something to be finished.
fn set_recovery(block: &mut [u8], needed: bool) {
    let sb = &mut block[SUPER_AT..SUPER_AT + 1024];
    let mut incompatible = le32(sb, 0x60) & !NEEDS_RECOVERY;
    if needed {
        incompatible |= NEEDS_RECOVERY;
    }
    sb[0x60..0x64].copy_from_slice(&incompatible.to_le_bytes());
    if le32(sb, 0x64) & SUMS != 0 {
        let sum = crc32c(!0, &sb[..0x3FC]);
        sb[0x3FC..].copy_from_slice(&sum.to_le_bytes());
    }
}

pub fn least(disk: &File, place: Partition, device: &Path) -> io::Result<u64> {
    let block = first_block(disk, place)?;
    let sb = &block[SUPER_AT..SUPER_AT + 1024];
    let incompatible = le32(sb, 0x60);
    if incompatible & NEEDS_RECOVERY != 0 || le16(sb, 0x3A) & 1 == 0 {
        return refuse(RUNNING);
    }
    if le16(sb, 0x3A) & 2 != 0 {
        return refuse(ERRORS);
    }
    let four_kilobytes = le32(sb, 0x18) == 2;
    let own_journal = le32(sb, 0x5C) & HAS_JOURNAL != 0 && incompatible & JOURNAL_ELSEWHERE == 0;
    if !four_kilobytes || !own_journal || incompatible & (MULTIPLE_MOUNTS | LISTS_APART) != 0 {
        return refuse(OTHER_KIND);
    }
    check(device)?;
    let output = tool("resize2fs").arg("-P").arg("-f").arg(device).output()?;
    let told = said(&output);
    let blocks: Option<u64> = told
        .split("minimum size of the filesystem: ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok());
    match blocks {
        Some(blocks) if output.status.success() => Ok(blocks * BLOCK),
        _ => refuse(NOT_CHANGED),
    }
}

/// Every list read and held against the others; nothing written.
fn check(device: &Path) -> io::Result<()> {
    let output = tool("e2fsck").args(["-f", "-n"]).arg(device).output()?;
    if output.status.code() != Some(0) {
        return refuse(ERRORS);
    }
    Ok(())
}

pub fn free(place: Partition, device: &Path) -> io::Result<Free> {
    let output = tool("dumpe2fs").arg(device).output()?;
    if !output.status.success() {
        return refuse(NOT_CHANGED);
    }
    let told = String::from_utf8_lossy(&output.stdout);
    Ok(free_in(&told, place.sectors * SECTOR / BLOCK))
}

/// The blocks in the lines "  Free blocks: 13735-32767, 40000" of the
/// groups.
fn free_in(told: &str, blocks: u64) -> Free {
    let mut free = Free::none(blocks);
    for line in told.lines() {
        let Some(list) = line.strip_prefix("  Free blocks: ") else {
            continue;
        };
        for part in list.split(',').map(str::trim) {
            let (from, to) = part.split_once('-').unwrap_or((part, part));
            if let (Ok(from), Ok(to)) = (from.parse::<u64>(), to.parse::<u64>()) {
                (from..=to.min(blocks)).for_each(|block| free.add(block));
            }
        }
    }
    free
}

/// The blocks the journal is in, in its order.
pub fn journal_blocks(device: &Path) -> io::Result<Vec<u64>> {
    let output = tool("debugfs").args(["-R", "stat <8>"]).arg(device).output()?;
    blocks_in(&String::from_utf8_lossy(&output.stdout)).map_or_else(|| refuse(NOT_CHANGED), Ok)
}

/// The blocks in "(ETB0):9, (0-1023):5000-6023, (1024):7000": a file's by
/// their numbers in it. The map's own (`ETB0`, `IND`) are not of the file.
fn blocks_in(told: &str) -> Option<Vec<u64>> {
    let list = told.split_once("EXTENTS:\n").or_else(|| told.split_once("BLOCKS:\n"))?.1;
    let mut blocks = Vec::new();
    for part in list.split([',', '\n']).map(str::trim) {
        let Some((within, at)) = part.strip_prefix('(').and_then(|part| part.split_once("):")) else {
            continue;
        };
        let Ok(first) = within.split('-').next()?.parse::<usize>() else {
            continue;
        };
        let (from, to) = at.split_once('-').unwrap_or((at, at));
        let (from, to) = (from.parse::<u64>().ok()?, to.parse::<u64>().ok()?);
        // In order and with none left out.
        if first != blocks.len() || to < from {
            return None;
        }
        blocks.extend(from..=to);
    }
    Some(blocks)
}

pub fn resize(device: &Path, bytes: u64, step: &mut dyn FnMut(u32)) -> io::Result<()> {
    let mut command = tool("resize2fs");
    // Checked a moment ago, by `least`: `-f` only spares it being marked
    // as checked first.
    command
        .args(["-f", "-p"])
        .arg(device)
        .arg(format!("{}k", bytes / 1024));
    // Its bars are drawn over themselves without a return: nothing to go
    // by but that it runs.
    let (went, _) = run_with_steps(command, "", |_| None, step)?;
    if !went {
        return refuse(NOT_CHANGED);
    }
    check(device).map_err(|_| io::Error::other(NOT_CHANGED))
}

pub fn whole(device: &Path) -> io::Result<()> {
    check(device)
}

/// How many bytes the list of groups has, by the superblock in `block`: it
/// is in the blocks from 1 on. The file system is made of such groups, of
/// 128 MB each, and a shorter one has fewer.
fn groups_length(block: &[u8]) -> u64 {
    let sb = &block[SUPER_AT..SUPER_AT + 1024];
    let wide = le32(sb, 0x60) & WIDE != 0;
    let mut blocks = u64::from(le32(sb, 4));
    if wide {
        blocks |= u64::from(le32(sb, 0x150)) << 32;
    }
    let size = if wide { u64::from(le16(sb, 0xFE)).max(64) } else { 32 };
    blocks.div_ceil(u64::from(le32(sb, 0x20)).max(1)) * size
}

/// What is written, in order.
///
/// Whoever opens the file system to finish what the journal has reads the
/// superblock and the list of groups first, and has to find them fitting
/// (a list shorter than the superblock says sends `e2fsck` to an old copy
/// elsewhere, and Linux doesn't mount it). So until the new superblock is
/// in place the groups that go stay in the list, where they are read by
/// nobody once it is. A whole block of them is something else's from then
/// on (`others`: the file system's own, to grow by): it goes in place after
/// the superblock, and before the journal is empty, which has it too.
///
/// Where the journal is they find by the list of groups too, and it may
/// have moved (to `moved`). So what is to be done is written into both.
pub fn stages(disk: &File, place: Partition, held: &Held, moved: &[u64]) -> io::Result<Vec<Stage>> {
    let blocks = {
        let before = super::serve(disk, place, Free::default(), 0, "journal")?;
        journal_blocks(before.path())?
    };
    let mut marked = first_block(disk, place)?;
    set_recovery(&mut marked, true);
    let new_first = held.bytes(0).unwrap_or_else(|| marked.clone());
    let (old_groups, new_groups) = (groups_length(&marked), groups_length(&new_first));

    let (mut changes, mut groups, mut rest, mut last) = (Vec::new(), Vec::new(), Vec::new(), vec![0]);
    let mut others = Vec::new();
    for block in held.held() {
        let mut bytes = held.bytes(block).unwrap_or_default();
        let of_groups = block > 0 && (block - 1) * BLOCK < old_groups;
        if of_groups {
            let kept = new_groups.saturating_sub((block - 1) * BLOCK).min(BLOCK) as usize;
            if kept == 0 {
                others.push(block);
            } else {
                last.push(block);
                let at = place.start * SECTOR + block * BLOCK;
                disk.read_exact_at(&mut bytes[kept..], at + kept as u64)?;
            }
        } else if block > 0 {
            rest.push(block);
        }
        // Over the journal itself nothing can be written by way of it.
        if bytes.len() as u64 != BLOCK || blocks.contains(&block) {
            return refuse(NOT_CHANGED);
        }
        if block == 0 {
            set_recovery(&mut bytes, true);
        }
        if of_groups && !others.contains(&block) {
            groups.push((block * BLOCK, bytes.clone()));
        }
        changes.push((block, bytes));
    }
    let Some(&journal_at) = blocks.first() else {
        return refuse(NOT_CHANGED);
    };
    let mut first = vec![0u8; BLOCK as usize];
    disk.read_exact_at(&mut first, place.start * SECTOR + journal_at * BLOCK)?;
    let Some(journal) = Journal::read(&first, &blocks) else {
        return refuse(RUNNING);
    };
    // Finished from the old place, the one it has moved to has nothing left
    // to be done.
    if let Some(&to) = moved.first().filter(|&&to| to != journal_at) {
        changes.push((to, journal.emptied()));
    }
    let Some(written) = journal.transaction(&changes) else {
        return refuse("There is too much to move at once. Leave the other system more space.");
    };

    // Each of the journal's blocks, and the one it is once moved. Not over
    // what is in use, or over another of its own.
    if moved.len() != blocks.len() {
        return refuse(NOT_CHANGED);
    }
    let known = |block: u64| written.iter().any(|(at, _)| *at == block) || block == journal_at;
    let in_both = |block: u64, bytes: Vec<u8>| -> Option<Vec<(u64, Vec<u8>)>> {
        let to = moved[blocks.iter().position(|&at| at == block)?];
        let own = (block * BLOCK, bytes.clone());
        if to == block {
            return Some(vec![own]);
        }
        (held.passed_to(to) && !known(to)).then(|| vec![own, (to * BLOCK, bytes)])
    };
    let mut transaction = Vec::new();
    for (block, bytes) in &written {
        match in_both(*block, bytes.clone()) {
            Some(writes) => transaction.extend(writes),
            None => return refuse(NOT_CHANGED),
        }
    }
    let counting = in_both(journal_at, journal.counting());
    let emptied = in_both(journal_at, journal.emptied());
    let (Some(counting), Some(emptied)) = (counting, emptied) else {
        return refuse(NOT_CHANGED);
    };
    let mut first = new_first;
    set_recovery(&mut first, true);
    Ok(vec![
        // All of it into the journal, which nobody reads yet.
        Stage::Write(transaction),
        // The mark that the journal is to be read, which is still empty.
        Stage::Write(vec![(0, marked)]),
        // The sector that makes it count, in each: from here on, what is not in
        // place yet the journal has.
        Stage::Write(counting),
        // Into place: all but the lists it is opened by, the list of
        // groups, and the first block, still marked.
        Stage::Put(rest),
        Stage::Write(groups),
        Stage::Write(vec![(0, first)]),
        Stage::Put(others),
        // The journal empty again, and then the mark off, and what the
        // list of groups had left over.
        Stage::Write(emptied),
        Stage::Put(vec![0]),
        Stage::Put(last),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_journal_in_pieces_is_followed() {
        let told = "Inode: 8\nEXTENTS:\n(ETB0):9, (0-2):50-52, (3):70\n";
        assert_eq!(blocks_in(told), Some(vec![50, 51, 52, 70]));
        assert_eq!(blocks_in("EXTENTS:\n(0-2):50-52, (4):70\n"), None);
    }

    #[test]
    fn free_blocks_are_read_from_what_the_tool_lists() {
        let told = "Free blocks:              492884\nGroup 0: (Blocks 0-32767)\n  Free blocks: 3-4, 9\n  Free inodes: 1-2\n  Free blocks: \n";
        let free = free_in(told, 12);
        let found: Vec<u64> = (0..12).filter(|&block| free.has(block)).collect();
        assert_eq!(found, vec![3, 4, 9]);
    }
}

//! Windows' file system, by `ntfsresize`.
//!
//! What it changes in place are the lists: records of the files that moved
//! (a kilobyte each), the map of what is in use, the empty journal, the
//! first sector with the length. A record that is still the old one says
//! where the file was, and there it still is; the new one says where it
//! was copied to. So with any of them written and any not, every file is
//! whole, and only the map may be behind, which Windows' own check puts
//! right. What is written first ([`stages`]) is therefore the mark that has Windows
//! check the disk as it starts, and last the first sector, by which the
//! file system gets its new length. Before any of it, all of it is kept
//! elsewhere on the disk, to be finished by the next start of the stick
//! (`redo.rs`).

use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Stdio;

use super::{refuse, run_with_steps, said, tool, NOT_CHANGED, Stage};
use crate::held::{Free, Held, BLOCK};
use crate::layout::{Partition, SECTOR};

const ASLEEP: &str = "Windows is not fully shut down. Start Windows, hold Shift while choosing Shut Down, then start from the stick again.";
const UNCHECKED: &str = "Windows needs to check its disk. Start Windows, wait until the check has finished, then hold Shift while choosing Shut Down.";

/// What `ntfsresize` said against it, as a sentence for a person.
fn why(told: &str) -> &'static str {
    let has = |words: &str| told.contains(words);
    if has("hibernat") || has("Fast Restart") || has("fast restart") {
        ASLEEP
    } else if has("chkdsk") || has("scheduled for check") || has("inconsistent") || has("corrupt") {
        UNCHECKED
    } else if has("bad sector") {
        "The disk has bad sectors, so nothing on it is moved."
    } else {
        NOT_CHANGED
    }
}

/// Whether Windows sleeps on the disk: a file it writes its memory to
/// begins so. Fast Startup, on in every Windows as it comes, does it at
/// each Shut Down.
fn asleep(device: &Path) -> io::Result<bool> {
    let mut child = tool("ntfscat")
        .arg(device)
        .arg("hiberfil.sys")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut start = Vec::new();
    child
        .stdout
        .take()
        .expect("piped")
        .take(4096)
        .read_to_end(&mut start)?;
    // It may be gigabytes long: no more of it is wanted.
    let _ = child.kill();
    let _ = child.wait();
    let sleeping = [&b"hibr"[..], b"HIBR", b"wake", b"WAKE", b"RSTR", b"rstr"];
    // `wake` is what is left of a sleep that Windows woke from.
    Ok(sleeping.iter().any(|mark| start.starts_with(mark)) && !start.to_ascii_lowercase().starts_with(b"wake"))
}

pub fn least(device: &Path) -> io::Result<u64> {
    if asleep(device)? {
        return refuse(ASLEEP);
    }
    let output = tool("ntfsresize")
        .args(["--info", "--no-progress-bar"])
        .arg(device)
        .output()?;
    let told = said(&output);
    if !output.status.success() {
        return refuse(why(&told));
    }
    at_bytes(&told).map_or_else(|| refuse(NOT_CHANGED), Ok)
}

/// The size in "You might resize at 32284672 bytes or 33 MB".
fn at_bytes(told: &str) -> Option<u64> {
    let rest = &told[told.find("You might resize at ")? + 20..];
    rest.split_whitespace().next()?.parse().ok()
}

fn cluster_size(disk: &File, place: Partition) -> io::Result<u64> {
    let mut first = [0u8; 512];
    disk.read_exact_at(&mut first, place.start * SECTOR)?;
    let sector = u64::from(u16::from_le_bytes([first[11], first[12]]));
    // More than 64 KB is written as a power, negative.
    let per = first[13];
    let sectors = if per > 128 { 1u64 << (256 - u32::from(per)).min(16) } else { u64::from(per) };
    let size = sector * sectors;
    if !size.is_power_of_two() || !(512..=2 << 20).contains(&size) {
        return refuse(UNCHECKED);
    }
    Ok(size)
}

/// The blocks nothing is in: by the file system's own map ($Bitmap).
pub fn free(disk: &File, place: Partition, device: &Path) -> io::Result<Free> {
    let cluster = cluster_size(disk, place)?;
    let output = tool("ntfscat").args(["-i", "6"]).arg(device).output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return refuse(NOT_CHANGED);
    }
    let clusters = place.sectors * SECTOR / cluster;
    Ok(free_blocks(&output.stdout, clusters, cluster))
}

fn free_blocks(map: &[u8], clusters: u64, cluster: u64) -> Free {
    let is_free = |number: u64| {
        number < clusters
            && map
                .get((number / 8) as usize)
                .is_some_and(|byte| byte & (1 << (number % 8)) == 0)
    };
    let blocks = clusters * cluster / BLOCK;
    let mut free = Free::none(blocks);
    for block in 0..blocks {
        let from = block * BLOCK / cluster;
        let to = ((block + 1) * BLOCK - 1) / cluster;
        if (from..=to).all(is_free) {
            free.add(block);
        }
    }
    free
}

pub fn resize(device: &Path, bytes: u64, step: &mut dyn FnMut(u32)) -> io::Result<()> {
    let mut command = tool("ntfsresize");
    command.arg("--size").arg(bytes.to_string()).arg(device);
    // It asks before it starts. Forced not to, it would not mind a disk
    // that needs checking either.
    let percent = |text: &str| -> Option<u32> {
        let words = text.split(" percent completed").next()?;
        let number = words.split_whitespace().last()?;
        text.contains(" percent completed").then_some(())?;
        Some(number.parse::<f32>().ok()? as u32)
    };
    let (went, told) = run_with_steps(command, "y\n", percent, step)?;
    if !went || !told.contains("Successfully resized") {
        return refuse(why(&told));
    }
    whole_but_marked(device)
}

/// The checks `ntfsresize` makes before a change, of the file system as it
/// is now: every record read, and its clusters held against the map. It
/// has marked it to be checked by Windows, which is only that: forced once
/// it goes on past the mark, and past nothing else.
fn whole_but_marked(device: &Path) -> io::Result<()> {
    let output = tool("ntfsresize")
        .args(["--info", "--force", "--no-progress-bar"])
        .arg(device)
        .output()?;
    let told = said(&output);
    if output.status.success() && at_bytes(&told).is_some() {
        return Ok(());
    }
    refuse(NOT_CHANGED)
}

pub fn whole(device: &Path) -> io::Result<()> {
    whole_but_marked(device).map_err(|_| {
        io::Error::other("Windows' disk needs checking. Start Windows before anything else, and let it check.")
    })
}

/// Where the flags of the volume are in its record: in bytes from the
/// partition's start, in the list and in the list's second copy.
fn marks(disk: &File, place: Partition) -> io::Result<Vec<u64>> {
    let start = place.start * SECTOR;
    let mut first = [0u8; 512];
    disk.read_exact_at(&mut first, start)?;
    let cluster = cluster_size(disk, place)?;
    let le64 = |at: usize| u64::from_le_bytes(first[at..at + 8].try_into().unwrap());
    let per = first[64] as i8;
    let record = if per < 0 { 1u64 << (-i32::from(per)).min(16) } else { per as u64 * cluster };
    let mut marks = Vec::new();
    for list in [le64(48), le64(56)] {
        let at = list * cluster + 3 * record;
        let mut bytes = vec![0u8; record as usize];
        disk.read_exact_at(&mut bytes, start + at)?;
        match flags_in(&bytes) {
            Some(offset) => marks.push(at + offset as u64),
            None => return refuse(UNCHECKED),
        }
    }
    Ok(marks)
}

/// The place of the volume's flags in its record (number 3).
fn flags_in(record: &[u8]) -> Option<usize> {
    let le16 = |at: usize| Some(usize::from(u16::from_le_bytes(record.get(at..at + 2)?.try_into().ok()?)));
    let le32 = |at: usize| Some(u32::from_le_bytes(record.get(at..at + 4)?.try_into().ok()?));
    if record.get(..4)? != b"FILE" {
        return None;
    }
    let mut at = le16(20)?;
    loop {
        match le32(at)? {
            0x70 => {
                let flags = at + le16(at + 20)? + 10;
                // Not over a sector's last two bytes, which are a check.
                return (flags + 2 <= record.len() && flags % 512 < 508).then_some(flags);
            }
            0xFFFF_FFFF => return None,
            _ => at += (le32(at + 4)? as usize).max(8),
        }
    }
}

/// What is written, in order: the mark; the lists; the records of the lists
/// themselves (the first four, where the mark is, and their second copy);
/// and the first sector, which says where those are.
pub fn stages(disk: &File, place: Partition, held: &Held) -> io::Result<Vec<Stage>> {
    let mut marked = Vec::new();
    let mut own = Vec::new();
    for at in marks(disk, place)? {
        own.push(at / BLOCK);
        let mut flags = [0u8; 1];
        disk.read_exact_at(&mut flags, place.start * SECTOR + at)?;
        marked.push((at, vec![flags[0] | 1]));
    }
    let (own, rest) = held
        .held()
        .into_iter()
        .filter(|&block| block != 0)
        .partition(|block| own.contains(block));
    Ok(vec![Stage::Write(marked), Stage::Put(rest), Stage::Put(own), Stage::Put(vec![0])])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_is_free_when_all_of_its_clusters_are() {
        // Clusters of 1 KB: 0-3 used in part, 4-7 free.
        let free = free_blocks(&[0b0000_0100], 8, 1024);
        assert!(!free.has(0) && free.has(1));
        // Of 16 KB: four blocks each. Past the map nothing is.
        let free = free_blocks(&[0b0000_0001], 9, 16384);
        assert!(!free.has(3) && free.has(4) && free.has(31) && !free.has(32));
    }

    #[test]
    fn what_the_tool_says_becomes_what_to_do() {
        assert_eq!(why("ERROR: Volume is scheduled for check.\nRun chkdsk /f"), UNCHECKED);
        assert_eq!(why("Windows is hibernated, refused to mount."), ASLEEP);
        assert_eq!(why("No space"), NOT_CHANGED);
        assert_eq!(at_bytes("You might resize at 32284672 bytes or 33 MB (freeing"), Some(32_284_672));
    }
}

//! Another system's partition, changed without being changed: every write
//! to a place in use is held back in memory until all of them are known.
//!
//! The tools that make a file system smaller (`ntfsresize`, `resize2fs`)
//! move what is in the way and rewrite the lists of what is where, in
//! place, for as long as it takes. A power cut meanwhile leaves the file
//! system half one way and half the other. So they are not given the
//! partition: they are given a file that reads as the partition does
//! (`fuse.rs`), and what they write to it is dealt with here:
//!
//! - **to a block nothing was in** (the file system's own map says which:
//!   [`Free`]) it goes through to the disk. That is where moved files are
//!   copied to, all the bulk of the work, and the system there doesn't
//!   miss it: the block is free as far as it knows;
//! - **to a block in use** it is kept here, and only what reads this file
//!   sees it. These are the lists: a few megabytes.
//!
//! So until [`Held::put`] nothing the other system has is changed, however
//! long the copying takes and whatever goes wrong: a tool that fails, a
//! disk that stops answering, the power. By then the file system as it
//! will be has been checked whole. What is left is to write what is held,
//! which takes a moment, in an order `shrink.rs` knows for each kind of
//! file system.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

/// What is held back is held in pieces of this many bytes.
pub const BLOCK: u64 = 4096;

/// Which blocks of a partition nothing is in.
#[derive(Clone, Debug, Default)]
pub struct Free {
    bits: Vec<u64>,
}

impl Free {
    pub fn none(blocks: u64) -> Free {
        Free {
            bits: vec![0; blocks.div_ceil(64) as usize],
        }
    }

    pub fn has(&self, block: u64) -> bool {
        self.bits
            .get((block / 64) as usize)
            .is_some_and(|word| word & (1 << (block % 64)) != 0)
    }

    pub fn add(&mut self, block: u64) {
        if let Some(word) = self.bits.get_mut((block / 64) as usize) {
            *word |= 1 << (block % 64);
        }
    }
}

/// A block held back: most of those that are cleared are one byte over
/// and over (a journal is sixty megabytes of them).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Block {
    Filled(u8),
    Bytes(Box<[u8]>),
}

impl Block {
    fn of(bytes: &[u8]) -> Block {
        if bytes.iter().all(|&b| b == bytes[0]) {
            Block::Filled(bytes[0])
        } else {
            Block::Bytes(bytes.into())
        }
    }

    fn copy_to(&self, from: usize, into: &mut [u8]) {
        match self {
            Block::Filled(byte) => into.fill(*byte),
            Block::Bytes(bytes) => into.copy_from_slice(&bytes[from..from + into.len()]),
        }
    }
}

pub struct Held {
    disk: File,
    /// Where the partition is on it, and how long it is, in bytes.
    start: u64,
    length: u64,
    free: Free,
    /// Those of them something was written to since.
    touched: Free,
    blocks: BTreeMap<u64, Block>,
    /// Bytes held (one-byte blocks take none), and the most there may be.
    size: u64,
    limit: u64,
    /// Bytes gone through to places nothing was in.
    #[cfg_attr(not(test), allow(dead_code))]
    pub passed: u64,
    /// What went wrong first. Nothing more is written after it.
    pub failed: Option<String>,
}

impl Held {
    pub fn new(disk: File, start: u64, length: u64, free: Free, limit: u64) -> Held {
        Held {
            disk,
            start,
            length,
            touched: Free {
                bits: vec![0; free.bits.len()],
            },
            free,
            blocks: BTreeMap::new(),
            size: 0,
            limit,
            passed: 0,
            failed: None,
        }
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    /// Whether nothing was in `block`, and nothing is.
    pub fn untouched(&self, block: u64) -> bool {
        self.free.has(block) && !self.touched.has(block)
    }

    /// Whether something was written to `block`, where nothing was.
    pub fn passed_to(&self, block: u64) -> bool {
        self.touched.has(block)
    }

    /// The numbers of the blocks held, in order.
    pub fn held(&self) -> Vec<u64> {
        self.blocks.keys().copied().collect()
    }

    fn failing(&mut self, error: io::Error) -> io::Error {
        let said = error.to_string();
        self.failed.get_or_insert(said);
        error
    }

    /// What is `at` bytes into the partition, as it will be. Short at its
    /// end.
    pub fn read(&mut self, at: u64, into: &mut [u8]) -> io::Result<usize> {
        let count = (into.len() as u64).min(self.length.saturating_sub(at)) as usize;
        let into = &mut into[..count];
        if count == 0 {
            return Ok(0);
        }
        if let Err(error) = self.disk.read_exact_at(into, self.start + at) {
            return Err(self.failing(error));
        }
        let last = (at + count as u64 - 1) / BLOCK;
        for (number, block) in self.blocks.range(at / BLOCK..=last) {
            let block_at = number * BLOCK;
            let from = at.max(block_at);
            let to = (at + count as u64).min(block_at + BLOCK);
            block.copy_to(
                (from - block_at) as usize,
                &mut into[(from - at) as usize..(to - at) as usize],
            );
        }
        Ok(count)
    }

    pub fn write(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        if let Some(why) = &self.failed {
            return Err(io::Error::other(why.clone()));
        }
        if at + bytes.len() as u64 > self.length {
            return Err(self.failing(io::Error::other("A write past the partition's end.")));
        }
        let end = at + bytes.len() as u64;
        let mut from = at;
        while from < end {
            let block = from / BLOCK;
            let free = self.free.has(block);
            // A run of blocks of one kind, in one go.
            let mut to = ((block + 1) * BLOCK).min(end);
            while free && to < end && self.free.has(to / BLOCK) {
                to = (to + BLOCK).min(end);
            }
            let piece = &bytes[(from - at) as usize..(to - at) as usize];
            if free {
                if let Err(error) = self.disk.write_all_at(piece, self.start + from) {
                    return Err(self.failing(error));
                }
                self.passed += piece.len() as u64;
                (block..=(to - 1) / BLOCK).for_each(|block| self.touched.add(block));
            } else {
                self.hold(block, (from - block * BLOCK) as usize, piece)?;
            }
            from = to;
        }
        Ok(())
    }

    fn hold(&mut self, block: u64, from: usize, piece: &[u8]) -> io::Result<()> {
        // The partition's last block may be a short one.
        let length = BLOCK.min(self.length - block * BLOCK) as usize;
        let mut whole = vec![0u8; length];
        if piece.len() < length {
            self.read(block * BLOCK, &mut whole)?;
        }
        whole[from..from + piece.len()].copy_from_slice(piece);
        let new = Block::of(&whole);
        let size = |block: &Block| match block {
            Block::Filled(_) => 0,
            Block::Bytes(bytes) => bytes.len() as u64,
        };
        self.size += size(&new);
        if let Some(old) = self.blocks.insert(block, new) {
            self.size -= size(&old);
        }
        if self.size > self.limit {
            return Err(self.failing(io::Error::other("There is too much to move for this computer's memory.")));
        }
        Ok(())
    }

    /// The bytes of a block held.
    pub fn bytes(&self, block: u64) -> Option<Vec<u8>> {
        let held = self.blocks.get(&block)?;
        let length = BLOCK.min(self.length - block * BLOCK) as usize;
        let mut bytes = vec![0u8; length];
        held.copy_to(0, &mut bytes);
        Some(bytes)
    }

    /// Everything that went through, on the disk for good.
    pub fn settle(&mut self) -> io::Result<()> {
        if let Some(why) = &self.failed {
            return Err(io::Error::other(why.clone()));
        }
        self.disk.sync_all()
    }

    /// Write the blocks of `order` that are held onto the disk, neighbours
    /// together, and flush them.
    pub fn put(&mut self, order: &[u64]) -> io::Result<()> {
        let mut run: Vec<u8> = Vec::new();
        let mut run_at = 0;
        for &block in order {
            let Some(bytes) = self.bytes(block) else {
                continue;
            };
            let at = block * BLOCK;
            if !run.is_empty() && (run_at + run.len() as u64 != at || run.len() >= 1 << 20) {
                self.disk.write_all_at(&run, self.start + run_at)?;
                run.clear();
            }
            if run.is_empty() {
                run_at = at;
            }
            run.extend(bytes);
        }
        if !run.is_empty() {
            self.disk.write_all_at(&run, self.start + run_at)?;
        }
        self.disk.sync_all()
    }

    /// Whether the disk now has all that was held.
    pub fn is_put(&self) -> io::Result<bool> {
        for &block in self.blocks.keys() {
            let wanted = self.bytes(block).unwrap_or_default();
            let mut found = vec![0u8; wanted.len()];
            self.disk.read_exact_at(&mut found, self.start + block * BLOCK)?;
            if found != wanted {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(blocks: u64) -> File {
        let path = std::env::temp_dir().join(format!("saule-held-{}-{blocks}", std::process::id()));
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        file.write_all_at(&vec![7u8; (blocks * BLOCK) as usize], 0).unwrap();
        file
    }

    #[test]
    fn what_is_in_use_stays_until_all_is_put() {
        let file = disk(10);
        let mut free = Free::none(8);
        free.add(3);
        free.add(4);
        // The partition starts a block into the disk.
        let mut held = Held::new(file.try_clone().unwrap(), BLOCK, 8 * BLOCK, free, 1 << 20);
        // From the middle of block 2, over the free 3 and 4, into 5.
        let new: Vec<u8> = (0..3 * BLOCK).map(|i| (i % 251) as u8).collect();
        held.write(2 * BLOCK + 100, &new).unwrap();
        assert_eq!(held.held(), vec![2, 5]);
        assert_eq!(held.passed, 2 * BLOCK);

        let mut on_disk = vec![0u8; 8 * BLOCK as usize];
        file.read_exact_at(&mut on_disk, BLOCK).unwrap();
        for block in [0, 1, 2, 5, 6, 7] {
            assert!(on_disk[block * 4096..][..4096].iter().all(|&b| b == 7), "{block}");
        }
        // Read back it is all there.
        let mut back = vec![0u8; new.len()];
        assert_eq!(held.read(2 * BLOCK + 100, &mut back).unwrap(), new.len());
        assert_eq!(back, new);
        assert!(!held.is_put().unwrap());
        held.settle().unwrap();
        held.put(&held.held()).unwrap();
        assert!(held.is_put().unwrap());
        file.read_exact_at(&mut back, 3 * BLOCK + 100).unwrap();
        assert_eq!(back, new);
    }

    #[test]
    fn more_than_there_is_room_for_stops_it_and_nothing_in_use_was_written() {
        let file = disk(12);
        let mut held = Held::new(file.try_clone().unwrap(), 0, 12 * BLOCK, Free::none(12), 2 * BLOCK);
        // One byte over and over takes no room.
        held.write(0, &vec![0xFF; 8 * BLOCK as usize]).unwrap();
        let noise: Vec<u8> = (0..3 * BLOCK).map(|i| (i % 7) as u8).collect();
        assert!(held.write(0, &noise).is_err());
        assert!(held.write(0, &[1]).is_err());
        assert!(held.settle().is_err());
        let mut on_disk = vec![0u8; 12 * BLOCK as usize];
        file.read_exact_at(&mut on_disk, 0).unwrap();
        assert!(on_disk.iter().all(|&b| b == 7));
    }

    #[test]
    fn a_partition_that_ends_in_the_middle_of_a_block_is_kept_to() {
        let file = disk(3);
        let mut held = Held::new(file.try_clone().unwrap(), 0, 2 * BLOCK + 512, Free::none(3), 1 << 20);
        held.write(2 * BLOCK, &[1; 512]).unwrap();
        assert!(held.write(2 * BLOCK + 512, &[1]).is_err());
        let mut held = Held::new(file.try_clone().unwrap(), 0, 2 * BLOCK + 512, Free::none(3), 1 << 20);
        held.write(2 * BLOCK + 511, &[1]).unwrap();
        held.put(&[2]).unwrap();
        let mut end = [0u8; 2];
        file.read_exact_at(&mut end, 2 * BLOCK + 511).unwrap();
        assert_eq!(end, [1, 7]);
        assert_eq!(held.read(2 * BLOCK + 500, &mut [0u8; 100]).unwrap(), 12);
    }
}

//! An ext4 file system's journal, written as Linux writes it (JBD2, whose
//! numbers are big-endian): one transaction, in the journal's oldest form,
//! without sums, which every kernel and `e2fsck` reads. Its order is kept
//! by the caller flushing in between.

const MAGIC: u32 = 0xC03B_3998;
const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const BLOCK: usize = 4096;

// A tag's flags.
const ESCAPED: u32 = 1;
const SAME_FILE_SYSTEM: u32 = 2;
const LAST: u32 = 8;

/// A block's header, 12 bytes; the first tag's name for the file system,
/// 16; and a tag, 8.
const HEADER: usize = 12;
const NAME: usize = 16;
const TAG: usize = 8;
const TAGS_IN_A_BLOCK: usize = (BLOCK - HEADER - NAME) / TAG;

pub struct Journal {
    first: Vec<u8>,
    /// Where on the partition each of its blocks is.
    blocks: Vec<u64>,
    sequence: u32,
    /// The first block a transaction may be in, and how many there are.
    from: usize,
    room: usize,
}

fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn header(kind: u32, sequence: u32) -> Vec<u8> {
    let mut block = vec![0u8; BLOCK];
    block[..4].copy_from_slice(&MAGIC.to_be_bytes());
    block[4..8].copy_from_slice(&kind.to_be_bytes());
    block[8..12].copy_from_slice(&sequence.to_be_bytes());
    block
}

impl Journal {
    /// The journal whose first block is `first`, in `blocks`. None when it
    /// isn't one, or has something that was not finished.
    pub fn read(first: &[u8], blocks: &[u64]) -> Option<Journal> {
        let kind = be32(first, 4);
        let length = be32(first, 16) as usize;
        // At its end some blocks may be kept for another use.
        let quick = if be32(first, 40) & 0x20 != 0 { be32(first, 0x54).max(256) as usize } else { 0 };
        let from = be32(first, 20) as usize;
        if be32(first, 0) != MAGIC
            || !(kind == 3 || kind == 4)
            || be32(first, 12) as usize != BLOCK
            || be32(first, 28) != 0
            || length > blocks.len()
            || from == 0
        {
            return None;
        }
        Some(Journal {
            first: first.to_vec(),
            blocks: blocks.to_vec(),
            sequence: be32(first, 24).max(1),
            from,
            room: length.checked_sub(quick + from)?,
        })
    }

    /// The blocks to write, and where on the partition, for `changes` (the
    /// place and the bytes of each) to be made at once. None when they
    /// don't fit.
    pub fn transaction(&self, changes: &[(u64, Vec<u8>)]) -> Option<Vec<(u64, Vec<u8>)>> {
        let mut written: Vec<Vec<u8>> = Vec::new();
        for some in changes.chunks(TAGS_IN_A_BLOCK) {
            let mut descriptor = header(DESCRIPTOR, self.sequence);
            let mut data = Vec::new();
            let mut at = HEADER;
            for (i, (block, bytes)) in some.iter().enumerate() {
                let mut bytes = bytes.clone();
                let mut flags = 0;
                // A block that begins as the journal's own do.
                if be32(&bytes, 0) == MAGIC {
                    bytes[..4].fill(0);
                    flags |= ESCAPED;
                }
                if i > 0 {
                    flags |= SAME_FILE_SYSTEM;
                }
                if i + 1 == some.len() {
                    flags |= LAST;
                }
                descriptor[at..at + 4].copy_from_slice(&u32::try_from(*block).ok()?.to_be_bytes());
                descriptor[at + 6..at + 8].copy_from_slice(&(flags as u16).to_be_bytes());
                at += TAG;
                if i == 0 {
                    descriptor[at..at + NAME].copy_from_slice(&self.first[48..64]);
                    at += NAME;
                }
                data.push(bytes);
            }
            written.push(descriptor);
            written.extend(data);
        }
        written.push(header(COMMIT, self.sequence));
        // It goes round at its end, so all of it but a block is room.
        (written.len() < self.room).then(|| {
            self.blocks[self.from..]
                .iter()
                .copied()
                .zip(written)
                .collect()
        })
    }

    fn first_with(&self, sequence: u32, start: u32) -> Vec<u8> {
        let mut first = self.first.clone();
        first[24..28].copy_from_slice(&sequence.to_be_bytes());
        first[28..32].copy_from_slice(&start.to_be_bytes());
        first
    }

    /// Its first block, that has the transaction count: with none of the
    /// later forms' features, as it is written in the first.
    pub fn counting(&self) -> Vec<u8> {
        let mut first = self.first_with(self.sequence, self.from as u32);
        first[40..44].fill(0);
        first[0x50] = 0;
        first[0xFC..0x100].fill(0);
        first
    }

    /// Its first block with nothing to be done, past the transaction.
    pub fn emptied(&self) -> Vec<u8> {
        let mut first = self.first_with(self.sequence.wrapping_add(1).max(1), 0);
        // The later forms have a sum over the first kilobyte.
        if be32(&first, 40) & 0x18 != 0 {
            first[0xFC..0x100].fill(0);
            let sum = crc32c(!0, &first[..1024]);
            first[0xFC..0x100].copy_from_slice(&sum.to_be_bytes());
        }
        first
    }
}

/// CRC-32C (Castagnoli), as ext4 sums by, from `sum` on.
pub fn crc32c(sum: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(sum, |mut sum, &byte| {
        sum ^= u32::from(byte);
        for _ in 0..8 {
            sum = if sum & 1 != 0 { (sum >> 1) ^ 0x82F6_3B78 } else { sum >> 1 };
        }
        sum
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_as_ext4_does() {
        assert_eq!(!crc32c(!0, b"123456789"), 0xE306_9283);
    }

    #[test]
    fn a_block_that_looks_like_the_journal_s_is_escaped_and_too_many_are_refused() {
        let mut first = header(4, 0);
        for (at, value) in [(12, 4096u32), (16, 10), (20, 1), (24, 7)] {
            first[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        let journal = Journal::read(&first, &(100..110).collect::<Vec<_>>()).unwrap();
        let written = journal.transaction(&[(5, header(9, 9)), (6, vec![1; BLOCK])]).unwrap();
        assert_eq!(written.iter().map(|w| w.0).collect::<Vec<_>>(), vec![101, 102, 103, 104]);
        assert_eq!(&written[1].1[..4], &[0; 4]);
        assert_eq!(written[0].1[HEADER + 7] as u32, ESCAPED);
        assert_eq!(be32(&written[3].1, 8), 7);
        assert!(journal.transaction(&vec![(5, vec![1; BLOCK]); 7]).is_none());
        // One that has something to finish is left alone.
        first[31] = 1;
        assert!(Journal::read(&first, &(100..110).collect::<Vec<_>>()).is_none());
    }
}

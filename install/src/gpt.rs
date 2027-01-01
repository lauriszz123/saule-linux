//! A GPT: the partition table a PC started by UEFI firmware boots from.
//!
//! The MBR of `layout.rs` is what a BIOS starts from, and what a stick
//! carries: removable, it is started by any firmware. A built-in disk is
//! another matter: a tablet's firmware (the Acer Iconia's, by Insyde) looks
//! for its EFI system partition only in a GPT, as Windows lays the disk
//! out, and says "no bootable device" for an MBR. So a disk installed to
//! from UEFI firmware gets a GPT, with the same partitions in the same
//! places:
//!
//! ```text
//!   sector 0          a "protective" MBR: one partition over the whole
//!                     disk, of a type nothing but a GPT reader knows
//!   sector 1          the GPT's header
//!   sectors 2–33      its 128 entries, of 128 bytes each
//!   …                 the partitions, from the first megabyte
//!   the last 33       a copy of the entries, then of the header, last
//! ```
//!
//! Each header carries a CRC-32 of itself and of the entries. GRUB for a
//! BIOS has no place on such a disk (its sectors after the first are the
//! GPT's), and is not wanted where the firmware is UEFI.
//!
//! [`entries`] reads either kind of table, for what has to find a
//! partition on any disk Saule Linux is on.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::layout::{self, Layout, Partition, SECTOR};

/// The partition types, as GUIDs are kept on disk: their first three
/// parts byte-swapped.
pub const SYSTEM_TYPE: [u8; 16] = guid(0xC12A7328, 0xF81F, 0x11D2, [0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
pub const LINUX_TYPE: [u8; 16] = guid(0x0FC63DAF, 0x8483, 0x4772, [0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4]);

const COUNT: usize = 128;
const SIZE: usize = 128;
/// Sectors the entries take: 128 × 128 bytes.
const ENTRY_SECTORS: u64 = (COUNT * SIZE) as u64 / SECTOR;

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7],
    ]
}

/// A disk of `sectors` laid out for a GPT: as an MBR disk, ending a
/// megabyte short of where the copy of the table is.
pub fn layout(sectors: u64) -> Option<Layout> {
    let room = sectors.checked_sub(1 + ENTRY_SECTORS)?;
    Layout::up_to(room / 2048 * 2048)
}

/// A partition as a table lists it: its number (from 1), where it is, and
/// whether it is the EFI system partition; in a GPT, the GUID it alone
/// has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub number: u32,
    pub partition: Partition,
    pub system: bool,
    pub unique: Option<[u8; 16]>,
}

/// The partitions in the table of the disk `file` is: a GPT's, where the
/// MBR only protects one, else the MBR's.
pub fn entries(file: &mut File) -> Vec<Entry> {
    let mut first = [0u8; 512];
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_exact(&mut first).is_err() {
        return Vec::new();
    }
    let from_mbr = layout::slots_in(&first);
    if from_mbr.iter().any(|(_, kind, _)| *kind == 0xEE) {
        return from_gpt(file).unwrap_or_default();
    }
    let mut found: Vec<Entry> = from_mbr
        .iter()
        .map(|(number, kind, partition)| Entry {
            number: *number,
            partition: *partition,
            system: *kind == layout::EFI_SYSTEM,
            unique: None,
        })
        .collect();
    // Those inside an extended partition, where Saule Linux is beside a
    // system that left one entry of the four.
    found.extend(crate::table::logical(file, &first).into_iter().map(|part| Entry {
        number: part.number,
        partition: part.place,
        system: false,
        unique: None,
    }));
    found
}

fn from_gpt(file: &mut File) -> Option<Vec<Entry>> {
    let mut header = [0u8; 512];
    file.seek(SeekFrom::Start(SECTOR)).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"EFI PART" {
        return None;
    }
    let at = u64::from_le_bytes(header[72..80].try_into().ok()?);
    let count = u32::from_le_bytes(header[80..84].try_into().ok()?) as usize;
    let size = u32::from_le_bytes(header[84..88].try_into().ok()?) as usize;
    if size < 128 || count > 1024 {
        return None;
    }
    let mut table = vec![0u8; count * size];
    file.seek(SeekFrom::Start(at * SECTOR)).ok()?;
    file.read_exact(&mut table).ok()?;
    Some(
        table
            .chunks_exact(size)
            .enumerate()
            .filter(|(_, entry)| entry[..16] != [0u8; 16])
            .filter_map(|(i, entry)| {
                let first = u64::from_le_bytes(entry[32..40].try_into().ok()?);
                let last = u64::from_le_bytes(entry[40..48].try_into().ok()?);
                Some(Entry {
                    number: i as u32 + 1,
                    partition: Partition {
                        start: first,
                        sectors: last.checked_add(1)?.checked_sub(first)?,
                    },
                    system: entry[..16] == SYSTEM_TYPE,
                    unique: entry[16..32].try_into().ok(),
                })
            })
            .collect(),
    )
}

/// The tables of a disk of `sectors` laid out as `layout`: what goes at
/// its start (34 sectors), and at its end (33), as bytes. `guids` are the
/// disk's own and one for each partition, in order.
pub fn tables(layout: &Layout, sectors: u64, guids: &[[u8; 16]; 4]) -> (Vec<u8>, Vec<u8>) {
    let last = sectors - 1;

    let mut parts = vec![(layout.system, LINUX_TYPE, "Saule Linux system")];
    if let Some(data) = layout.data {
        parts.push((data, LINUX_TYPE, "Saule Linux data"));
    }
    parts.push((layout.efi, SYSTEM_TYPE, "EFI system partition"));

    let mut table = vec![0u8; COUNT * SIZE];
    for (i, (partition, kind, name)) in parts.iter().enumerate() {
        let entry = &mut table[i * SIZE..(i + 1) * SIZE];
        entry[..16].copy_from_slice(kind);
        entry[16..32].copy_from_slice(&guids[i + 1]);
        entry[32..40].copy_from_slice(&partition.start.to_le_bytes());
        let end = partition.start + partition.sectors - 1;
        entry[40..48].copy_from_slice(&end.to_le_bytes());
        for (j, unit) in name.encode_utf16().take(36).enumerate() {
            entry[56 + j * 2..58 + j * 2].copy_from_slice(&unit.to_le_bytes());
        }
    }
    let table_crc = crc32(&table);

    let header = |mine: u64, other: u64, entries_at: u64| -> Vec<u8> {
        let mut h = vec![0u8; SECTOR as usize];
        h[..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&mine.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&(2 + ENTRY_SECTORS).to_le_bytes());
        h[48..56].copy_from_slice(&(last - 1 - ENTRY_SECTORS).to_le_bytes());
        h[56..72].copy_from_slice(&guids[0]);
        h[72..80].copy_from_slice(&entries_at.to_le_bytes());
        h[80..84].copy_from_slice(&(COUNT as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(SIZE as u32).to_le_bytes());
        h[88..92].copy_from_slice(&table_crc.to_le_bytes());
        let crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    };

    // The protective MBR: one partition of type 0xEE from sector 1 on.
    let mut mbr = vec![0u8; SECTOR as usize];
    let entry = &mut mbr[446..462];
    entry[1..4].copy_from_slice(&[0x00, 0x02, 0x00]);
    entry[4] = 0xEE;
    entry[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]);
    entry[8..12].copy_from_slice(&1u32.to_le_bytes());
    let covered = u32::try_from(last).unwrap_or(u32::MAX);
    entry[12..16].copy_from_slice(&covered.to_le_bytes());
    mbr[510] = 0x55;
    mbr[511] = 0xAA;

    let mut start = mbr;
    start.extend(header(1, last, 2));
    start.extend_from_slice(&table);

    let mut end = table;
    end.extend(header(last, 1, last - ENTRY_SECTORS));
    (start, end)
}

/// Write a GPT for `layout` on the disk `whole` of `sectors`, with zeros
/// over the rest of its first megabyte (whatever boot code and table were
/// there). The EFI system partition's GUID, for the firmware's entry.
pub fn write(whole: &mut File, layout: &Layout, sectors: u64) -> io::Result<[u8; 16]> {
    let mut guids = [[0u8; 16]; 4];
    for guid in &mut guids {
        *guid = random_guid()?;
    }
    let (start, end) = tables(layout, sectors, &guids);
    let mut head = vec![0u8; 1 << 20];
    head[..start.len()].copy_from_slice(&start);
    whole.seek(SeekFrom::Start(0))?;
    whole.write_all(&head)?;
    whole.seek(SeekFrom::Start((sectors - 1 - ENTRY_SECTORS) * SECTOR))?;
    whole.write_all(&end)?;
    whole.sync_all()?;
    let system = if layout.data.is_some() { 3 } else { 2 };
    Ok(guids[system])
}

/// A random GUID (version 4), as kept on disk.
pub fn random_guid() -> io::Result<[u8; 16]> {
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    // The version in the third part (kept byte-swapped), the variant in
    // the fourth.
    bytes[7] = (bytes[7] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    Ok(bytes)
}

/// CRC-32 as a GPT has it (IEEE 802.3, reflected).
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMMC: u64 = 61_071_360;

    #[test]
    fn crc32_is_the_usual_one() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn the_layout_ends_before_the_copy_of_the_table() {
        let layout = layout(EMMC).unwrap();
        let end = layout.efi.start + layout.efi.sectors;
        assert!(end <= EMMC - 33);
        assert_eq!(layout.efi.start % 2048, 0);
    }

    #[test]
    fn a_written_gpt_reads_back_with_its_partitions() {
        let path = std::env::temp_dir().join(format!("saule-gpt-{}", std::process::id()));
        let sectors = crate::layout::SMALLEST_DISK + 8 * 2048;
        let mut file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        file.set_len(sectors * SECTOR).unwrap();
        let layout = layout(sectors).unwrap();
        let system = write(&mut file, &layout, sectors).unwrap();

        let found = entries(&mut file);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].partition, layout.system);
        assert_eq!(found[1].partition, layout.data.unwrap());
        assert_eq!(found[2].partition, layout.efi);
        assert!(found[2].system && !found[0].system);
        assert_eq!(found[2].unique, Some(system));

        // Both headers' sums are right, and the copy points back.
        let mut sector = [0u8; 512];
        for at in [1, sectors - 1] {
            file.seek(SeekFrom::Start(at * SECTOR)).unwrap();
            file.read_exact(&mut sector).unwrap();
            let mut h = sector[..92].to_vec();
            let said = u32::from_le_bytes(h[16..20].try_into().unwrap());
            h[16..20].fill(0);
            assert_eq!(crc32(&h), said);
            assert_eq!(u64::from_le_bytes(sector[24..32].try_into().unwrap()), at);
        }
        // The MBR protects it.
        file.seek(SeekFrom::Start(0)).unwrap();
        file.read_exact(&mut sector).unwrap();
        assert_eq!(sector[446 + 4], 0xEE);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_mbr_disk_is_read_as_before() {
        let path = std::env::temp_dir().join(format!("saule-mbr-{}", std::process::id()));
        let sectors = crate::layout::SMALLEST_DISK + 8 * 2048;
        let mut file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        file.set_len(sectors * SECTOR).unwrap();
        let layout = Layout::disk(sectors).unwrap();
        let mut first = [0u8; 512];
        first[440..].copy_from_slice(&layout.table());
        file.write_all(&first).unwrap();
        let found = entries(&mut file);
        assert_eq!(found.len(), 3);
        assert!(found[2].system && found[2].unique.is_none());
        assert_eq!(found[2].number, 3);
        let _ = std::fs::remove_file(&path);
    }
}

/// A GPT disk the size of the Iconia's eMMC at `GPT_OUT`, for the other
/// tools to check (`sfdisk --verify`) and QEMU to boot: run by asking.
#[cfg(test)]
#[test]
#[ignore]
fn write_one_for_the_tools() {
    let path = std::env::var("GPT_OUT").unwrap();
    let sectors = 61_071_360u64;
    let mut file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.set_len(sectors * SECTOR).unwrap();
    write(&mut file, &layout(sectors).unwrap(), sectors).unwrap();
}

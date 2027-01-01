//! A disk's partition table, changed around the partitions of another
//! system.
//!
//! `gpt.rs` and `layout.rs` write a table over whatever was there. Beside
//! Windows or another Linux nothing may be lost: the table is read whole,
//! one partition is made shorter, Saule Linux's two are added where there
//! is room, and every other byte of it stays. What can't be read for
//! certain (a GPT whose sums are wrong, a table of both kinds at once) is
//! not touched.
//!
//! The change is a list of writes in an order ([`Change::write`]) in which
//! the power can go at any moment:
//!
//! - **a GPT** has two copies, each with a sum. The one at the disk's end
//!   is written first and flushed, then the one at its start. Until the
//!   first is whole the disk is read by the other: the old table or the
//!   new one, never half of either;
//! - **an MBR** is one sector, which a disk writes whole or not at all.
//!   Where Saule Linux's partitions go inside an extended one (an MBR has
//!   room for four, and Windows may have taken three), the sectors that
//!   list them are in its own part of the disk, and written before.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use crate::gpt::{crc32, LINUX_TYPE, SYSTEM_TYPE};
use crate::layout::{self, Partition, SECTOR};

/// A megabyte, in sectors: what partitions are lined up with.
pub const MB: u64 = 2048;

/// An extended partition's types: by cylinders, by sectors, Linux's own.
const EXTENDED: [u8; 3] = [0x05, 0x0F, 0x85];
const LINUX: u8 = 0x83;

/// A partition, by whichever table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// What the kernel calls it: `sda5` is 5.
    pub number: u32,
    pub place: Partition,
    pub kind: Kind,
    /// The one a BIOS is told to start (an MBR's mark).
    pub active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mbr(u8),
    Gpt([u8; 16]),
}

impl Part {
    pub fn end(&self) -> u64 {
        self.place.start + self.place.sectors
    }

    pub fn is_efi(&self) -> bool {
        matches!(self.kind, Kind::Mbr(layout::EFI_SYSTEM)) || self.kind == Kind::Gpt(SYSTEM_TYPE)
    }

    pub fn is_extended(&self) -> bool {
        matches!(self.kind, Kind::Mbr(kind) if EXTENDED.contains(&kind))
    }

    /// Inside an extended partition.
    pub fn is_logical(&self) -> bool {
        matches!(self.kind, Kind::Mbr(_)) && self.number > 4
    }
}

/// A table as it is on the disk.
#[derive(Clone, Debug)]
pub struct Table {
    sectors: u64,
    /// The disk's first sector: an MBR, or what protects a GPT.
    first: [u8; 512],
    gpt: Option<Gpt>,
    parts: Vec<Part>,
}

#[derive(Clone, Debug)]
struct Gpt {
    header: [u8; 512],
    entries: Vec<u8>,
    size: usize,
}

fn refuse<T>(why: &str) -> io::Result<T> {
    Err(io::Error::other(why))
}

const UNREADABLE: &str = "The disk's partition table is damaged.";

fn read_at(file: &mut File, sector: u64, buffer: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(sector * SECTOR))?;
    file.read_exact(buffer)
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

impl Gpt {
    /// The one whose header is in `sector`, if both its sums are right.
    fn read(file: &mut File, sector: u64) -> Option<Gpt> {
        let mut header = [0u8; 512];
        read_at(file, sector, &mut header).ok()?;
        let length = le32(&header, 12) as usize;
        if &header[..8] != b"EFI PART" || !(92..=512).contains(&length) || le64(&header, 24) != sector {
            return None;
        }
        let mut summed = header[..length].to_vec();
        summed[16..20].fill(0);
        if crc32(&summed) != le32(&header, 16) {
            return None;
        }
        let (count, size) = (le32(&header, 80) as usize, le32(&header, 84) as usize);
        if !(128..=4096).contains(&size) || count == 0 || count > 1024 {
            return None;
        }
        let mut entries = vec![0u8; count * size];
        read_at(file, le64(&header, 72), &mut entries).ok()?;
        (crc32(&entries) == le32(&header, 88)).then_some(Gpt { header, entries, size })
    }

    fn parts(&self) -> Option<Vec<Part>> {
        let mut parts = Vec::new();
        for (i, entry) in self.entries.chunks_exact(self.size).enumerate() {
            if entry[..16] == [0u8; 16] {
                continue;
            }
            let (first, last) = (le64(entry, 32), le64(entry, 40));
            parts.push(Part {
                number: i as u32 + 1,
                place: Partition {
                    start: first,
                    sectors: last.checked_add(1)?.checked_sub(first)?,
                },
                kind: Kind::Gpt(entry[..16].try_into().ok()?),
                active: false,
            });
        }
        Some(parts)
    }

    /// The header with its sums made again, saying it is in `mine` and the
    /// other copy in `other`, with its entries from `entries_at`.
    fn header_for(&self, mine: u64, other: u64, entries_at: u64) -> [u8; 512] {
        let mut header = self.header;
        header[24..32].copy_from_slice(&mine.to_le_bytes());
        header[32..40].copy_from_slice(&other.to_le_bytes());
        header[72..80].copy_from_slice(&entries_at.to_le_bytes());
        header[88..92].copy_from_slice(&crc32(&self.entries).to_le_bytes());
        header[16..20].fill(0);
        let length = le32(&header, 12) as usize;
        let sum = crc32(&header[..length]);
        header[16..20].copy_from_slice(&sum.to_le_bytes());
        header
    }

    fn entry_sectors(&self) -> u64 {
        (self.entries.len() as u64).div_ceil(SECTOR)
    }
}

/// The partitions inside an MBR's extended one, numbered from 5: each is
/// listed in a sector of its own, which says where the next such is. None
/// where the chain can't be followed to its end.
fn chain(file: &mut File, first: &[u8; 512]) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    for (_, kind, outer) in layout::slots_in(first) {
        if !EXTENDED.contains(&kind) {
            continue;
        }
        let mut at = outer.start;
        loop {
            let mut sector = [0u8; 512];
            read_at(file, at, &mut sector).ok()?;
            if sector[510..] != [0x55, 0xAA] {
                return None;
            }
            let mut next = None;
            for (_, kind, place) in layout::slots_in(&sector) {
                if EXTENDED.contains(&kind) {
                    next = Some(outer.start + place.start);
                } else {
                    parts.push(Part {
                        number: parts.len() as u32 + 5,
                        place: Partition {
                            start: at + place.start,
                            sectors: place.sectors,
                        },
                        kind: Kind::Mbr(kind),
                        active: false,
                    });
                }
            }
            match next {
                // Onwards only, or a damaged chain is followed for ever.
                Some(next) if next > at && next < outer.start + outer.sectors => at = next,
                Some(_) => return None,
                None => break,
            }
        }
    }
    Some(parts)
}

/// The partitions inside the extended one of the MBR `first`, if any.
pub fn logical(file: &mut File, first: &[u8; 512]) -> Vec<Part> {
    chain(file, first).unwrap_or_default()
}

/// What is asked for: one partition made shorter, and two made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// The partition made shorter, by its number, and its new length.
    pub shorter: Option<(u32, u64)>,
    /// The room Saule Linux gets: from the first sector to the last.
    pub room: Partition,
}

/// A table changed, not yet on the disk.
#[derive(Debug)]
pub struct Change {
    pub table: Table,
    /// Saule Linux's own partitions in it.
    pub system: Part,
    pub data: Part,
    /// The sectors that list partitions inside an extended one: where,
    /// and what.
    chain: Vec<(u64, [u8; 512])>,
}

impl Table {
    /// Read the table of the disk `file` is, `sectors` long. An error is a
    /// sentence for a person.
    pub fn read(file: &mut File, sectors: u64) -> io::Result<Table> {
        let mut first = [0u8; 512];
        read_at(file, 0, &mut first)?;
        let slots = layout::slots_in(&first);
        let protective = slots.iter().any(|(_, kind, _)| *kind == 0xEE);

        if protective {
            // Both kinds at once (some Macs with Windows): a change to one
            // would leave the other saying something else.
            if slots.len() > 1 {
                return refuse("The disk has two partition tables at once.");
            }
            let Some(gpt) = Gpt::read(file, 1) else {
                return refuse(UNREADABLE);
            };
            let Some(parts) = gpt.parts() else {
                return refuse(UNREADABLE);
            };
            return Table {
                sectors,
                first,
                gpt: Some(gpt),
                parts,
            }
            .checked();
        }

        if first[510..] != [0x55, 0xAA] {
            return refuse("The disk has no partition table.");
        }
        let mut parts: Vec<Part> = slots
            .iter()
            .map(|(number, kind, place)| Part {
                number: *number,
                place: *place,
                kind: Kind::Mbr(*kind),
                active: first[446 + (*number as usize - 1) * 16] == 0x80,
            })
            .collect();
        match chain(file, &first) {
            Some(inside) => parts.extend(inside),
            None => return refuse(UNREADABLE),
        }
        Table {
            sectors,
            first,
            gpt: None,
            parts,
        }
        .checked()
    }

    /// None of its partitions past the disk's end, or over another.
    fn checked(self) -> io::Result<Table> {
        let mut outer: Vec<&Part> = self.parts.iter().filter(|part| !part.is_logical()).collect();
        outer.sort_by_key(|part| part.place.start);
        let apart = outer.windows(2).all(|pair| pair[0].end() <= pair[1].place.start);
        if !apart || outer.iter().any(|part| part.end() > self.sectors || part.place.start == 0) {
            return refuse(UNREADABLE);
        }
        Ok(self)
    }

    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    pub fn is_gpt(&self) -> bool {
        self.gpt.is_some()
    }

    pub fn part(&self, number: u32) -> Option<&Part> {
        self.parts.iter().find(|part| part.number == number)
    }

    /// The first sector partitions may be in, and the one after the last.
    fn usable(&self) -> (u64, u64) {
        match &self.gpt {
            Some(gpt) => (
                le64(&gpt.header, 40).max(MB),
                (le64(&gpt.header, 48) + 1).min(self.sectors),
            ),
            None => (MB, self.sectors.min(layout::MBR_END)),
        }
    }

    /// The room no partition has, lined up to megabytes. What is free
    /// inside an extended partition is that partition's.
    pub fn gaps(&self) -> Vec<Partition> {
        let (start, end) = self.usable();
        let mut taken: Vec<(u64, u64)> = self
            .parts
            .iter()
            .filter(|part| !part.is_logical())
            .map(|part| (part.place.start, part.end()))
            .collect();
        taken.push((end, end));
        taken.sort_unstable();
        let mut gaps = Vec::new();
        let mut at = start;
        for (first, after) in taken {
            let from = at.div_ceil(MB) * MB;
            let to = first.min(end) / MB * MB;
            if to > from {
                gaps.push(Partition {
                    start: from,
                    sectors: to - from,
                });
            }
            at = at.max(after);
        }
        gaps
    }

    /// Whether two more partitions can be listed.
    pub fn has_room_for_two(&self) -> bool {
        match &self.gpt {
            Some(gpt) => gpt.entries.chunks_exact(gpt.size).filter(|e| e[..16] == [0u8; 16]).count() >= 2,
            None => {
                let used = self.parts.iter().filter(|part| !part.is_logical()).count();
                used <= 2 || (used == 3 && !self.parts.iter().any(Part::is_extended))
            }
        }
    }

    /// The table with what is `wanted`, its new partitions named by the
    /// GUIDs `unique` in a GPT.
    pub fn change(&self, wanted: &Wanted, unique: [[u8; 16]; 2]) -> io::Result<Change> {
        let mut table = self.clone();
        if let Some((number, sectors)) = wanted.shorter {
            table.resize(number, sectors)?;
        }
        let room = wanted.room;
        let fits = table
            .gaps()
            .iter()
            .any(|gap| room.start >= gap.start && room.start + room.sectors <= gap.start + gap.sectors);
        let least = 2 * MB + 2 * layout::SYSTEM_SECTORS;
        if !fits || room.start % MB != 0 || room.sectors < least || !self.has_room_for_two() {
            return refuse("There isn't enough free space on the disk.");
        }

        // A megabyte for GRUB and the mark (`beside.rs`), the system, and the data to the end. Inside
        // an extended partition each has the sector that lists it, and the
        // megabyte that is in, before it.
        let used = self.parts.iter().filter(|part| !part.is_logical()).count();
        let inside = table.gpt.is_none() && used == 3;
        let system = Partition {
            start: room.start + MB,
            sectors: layout::SYSTEM_SECTORS,
        };
        let data_at = system.start + system.sectors + if inside { MB } else { 0 };
        let data = Partition {
            start: data_at,
            sectors: room.start + room.sectors - data_at,
        };

        let mut chain = Vec::new();
        let (system, data) = if table.gpt.is_some() {
            (
                table.add(system, unique[0], "Saule Linux system")?,
                table.add(data, unique[1], "Saule Linux data")?,
            )
        } else if inside {
            table.add_slot(room, 0x0F)?;
            let list = |place: Partition, at: u64, next: Option<Partition>| {
                let mut sector = [0u8; 512];
                let within = Partition {
                    start: place.start - at,
                    sectors: place.sectors,
                };
                sector[446..462].copy_from_slice(&layout::entry(within, LINUX, false));
                if let Some(next) = next {
                    sector[462..478].copy_from_slice(&layout::entry(next, 0x05, false));
                }
                sector[510..].copy_from_slice(&[0x55, 0xAA]);
                (at, sector)
            };
            let second = data.start - MB;
            let rest = Partition {
                start: second - room.start,
                sectors: data.sectors + MB,
            };
            chain.push(list(system, room.start, Some(rest)));
            chain.push(list(data, second, None));
            let logical = |number, place| Part {
                number,
                place,
                kind: Kind::Mbr(LINUX),
                active: false,
            };
            let made = (logical(5, system), logical(6, data));
            table.parts.extend([made.0, made.1]);
            made
        } else {
            (table.add_slot(system, LINUX)?, table.add_slot(data, LINUX)?)
        };

        Ok(Change {
            table: table.checked()?,
            system,
            data,
            chain,
        })
    }

    /// The table without the partitions `numbers`, and without the
    /// extended one they were all that was in.
    pub fn without(&self, numbers: &[u32]) -> io::Result<Table> {
        let mut table = self.clone();
        let gone = |part: &Part| numbers.contains(&part.number);
        if let Some(gpt) = &mut table.gpt {
            for number in numbers {
                let at = (*number as usize - 1) * gpt.size;
                gpt.entries[at..at + gpt.size].fill(0);
            }
            table.parts.retain(|part| !gone(part));
            return Ok(table);
        }
        let inside: Vec<&Part> = self.parts.iter().filter(|part| part.is_logical()).collect();
        let mut slots: Vec<u32> = numbers.iter().copied().filter(|number| *number <= 4).collect();
        if inside.iter().any(|part| gone(part)) {
            if !inside.iter().all(|part| gone(part)) {
                return refuse("Saule Linux shares an extended partition with another system.");
            }
            slots.extend(self.parts.iter().filter(|part| part.is_extended()).map(|part| part.number));
        }
        for slot in &slots {
            let at = 446 + (*slot as usize - 1) * 16;
            table.first[at..at + 16].fill(0);
        }
        table.parts.retain(|part| !gone(part) && !slots.contains(&part.number));
        Ok(table)
    }

    /// Partition `number` made `sectors` long, never longer than it was.
    fn resize(&mut self, number: u32, sectors: u64) -> io::Result<()> {
        let Some(part) = self.parts.iter_mut().find(|part| part.number == number) else {
            return refuse("The partition is no longer there.");
        };
        if part.is_logical() || part.is_extended() || sectors == 0 || sectors > part.place.sectors {
            return refuse("The partition can't be made smaller.");
        }
        part.place.sectors = sectors;
        match &mut self.gpt {
            Some(gpt) => {
                let at = (number as usize - 1) * gpt.size;
                let last = part.place.start + sectors - 1;
                gpt.entries[at + 40..at + 48].copy_from_slice(&last.to_le_bytes());
            }
            None => {
                let at = 446 + (number as usize - 1) * 16;
                self.first[at + 12..at + 16].copy_from_slice(&(sectors as u32).to_le_bytes());
            }
        }
        Ok(())
    }

    /// A partition in the GPT's first empty entry.
    fn add(&mut self, place: Partition, unique: [u8; 16], name: &str) -> io::Result<Part> {
        let gpt = self.gpt.as_mut().expect("a GPT");
        let empty = gpt.entries.chunks_exact(gpt.size).position(|entry| entry[..16] == [0u8; 16]);
        let Some(index) = empty else {
            return refuse("The disk's partition table is full.");
        };
        let entry = &mut gpt.entries[index * gpt.size..][..128];
        entry.fill(0);
        entry[..16].copy_from_slice(&LINUX_TYPE);
        entry[16..32].copy_from_slice(&unique);
        entry[32..40].copy_from_slice(&place.start.to_le_bytes());
        entry[40..48].copy_from_slice(&(place.start + place.sectors - 1).to_le_bytes());
        for (i, unit) in name.encode_utf16().take(36).enumerate() {
            entry[56 + i * 2..58 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        let part = Part {
            number: index as u32 + 1,
            place,
            kind: Kind::Gpt(LINUX_TYPE),
            active: false,
        };
        self.parts.push(part);
        Ok(part)
    }

    /// A partition in the MBR's first empty entry.
    fn add_slot(&mut self, place: Partition, kind: u8) -> io::Result<Part> {
        let empty = (0..4usize).find(|i| self.first[446 + i * 16 + 4] == 0);
        let Some(index) = empty else {
            return refuse("The disk's partition table is full.");
        };
        let at = 446 + index * 16;
        self.first[at..at + 16].copy_from_slice(&layout::entry(place, kind, false));
        let part = Part {
            number: index as u32 + 1,
            place,
            kind: Kind::Mbr(kind),
            active: false,
        };
        self.parts.push(part);
        Ok(part)
    }

    /// The table, onto the disk: see the top of this file for the order.
    /// The boot code in the first sector stays what it is on the disk.
    pub fn write(&self, whole: &mut File) -> io::Result<()> {
        if let Some(gpt) = &self.gpt {
            let last = le64(&gpt.header, 32);
            let length = gpt.entry_sectors();
            // The copy at the end, its entries before its header.
            let at = last - length;
            let mut bytes = gpt.entries.clone();
            bytes.resize((length * SECTOR) as usize, 0);
            bytes.extend_from_slice(&gpt.header_for(last, 1, at));
            whole.seek(SeekFrom::Start(at * SECTOR))?;
            whole.write_all(&bytes)?;
            whole.sync_all()?;
            // Then the one at the start.
            let entries_at = le64(&gpt.header, 72);
            whole.seek(SeekFrom::Start(entries_at * SECTOR))?;
            whole.write_all(&gpt.entries)?;
            whole.seek(SeekFrom::Start(SECTOR))?;
            whole.write_all(&gpt.header_for(1, last, entries_at))?;
            return whole.sync_all();
        }
        let mut sector = [0u8; 512];
        read_at(whole, 0, &mut sector)?;
        sector[446..].copy_from_slice(&self.first[446..]);
        whole.seek(SeekFrom::Start(0))?;
        whole.write_all(&sector)?;
        whole.sync_all()
    }

    /// Whether `other` lists every partition of this one but `except`, in
    /// the same place and of the same kind.
    pub fn kept_in(&self, other: &Table, except: &[u32]) -> bool {
        self.parts
            .iter()
            .filter(|part| !except.contains(&part.number))
            .all(|part| other.parts.contains(part))
    }
}

impl Change {
    /// The changed table onto the disk, what lists the new partitions
    /// before what leads to it.
    pub fn write(&self, whole: &mut File) -> io::Result<()> {
        for (at, sector) in &self.chain {
            whole.seek(SeekFrom::Start(at * SECTOR))?;
            whole.write_all(sector)?;
        }
        whole.sync_all()?;
        self.table.write(whole)
    }
}

#[cfg(test)]
#[path = "table_tests.rs"]
mod tests;

//! Where things are on a disk Saule Linux boots from.
//!
//! The netbook has a BIOS and no EFI, so the disk has an MBR: the first
//! sector holds the boot code and a table of four partitions. A PC with
//! UEFI reads the same table, and starts from the partition marked as its
//! own, so one disk starts either kind of machine.
//!
//! ```text
//!   sector 0          MBR: GRUB's first stage, and the partition table
//!   sectors 1–2047    GRUB itself (`core.img`), in the gap every
//!                     partitioning tool leaves before the first megabyte
//!   partition 1       the system: the kernel, the initramfs it runs from,
//!                     a driver pack, and GRUB's configuration (ext2)
//!   partition 2       what the session keeps: `/data` (ext4, journaled)
//!   partition 3       GRUB for UEFI, at the end of the disk (FAT32, the
//!                     "EFI system partition")
//! ```
//!
//! The system has a partition of its own so that it is never mounted while
//! the machine runs: nothing a program does, and no power cut, can leave a
//! machine that does not boot. A USB stick has no data partition: the
//! system, then GRUB for UEFI.

/// Bytes in a sector, as an MBR and the BIOS count them.
pub const SECTOR: u64 = 512;

/// Where the first partition starts, in sectors: at the first megabyte.
pub const FIRST_PARTITION: u64 = 2048;

/// The system partition on a hard disk: room for the kernel and initramfs
/// several times over, so that a later, larger system still fits.
pub const SYSTEM_SECTORS: u64 = 512 * 2048;

/// The partition UEFI firmware starts from: as small as FAT32 comes, which
/// is what the firmware is promised. `scripts/mkgrub.sh` makes the file
/// system that fills it, and has the same number.
pub const EFI_SECTORS: u64 = 34 * 2048;

/// What an ext file system holding the system is called on a hard disk,
pub const SYSTEM_LABEL: &str = "SAULE-BOOT";
/// on the stick it is installed from,
pub const MEDIUM_LABEL: &str = "SAULE-INSTALL";
/// and the one that is `/data` (init looks for it by this name).
pub const DATA_LABEL: &str = "SAULE";

/// A partition: where it starts and how long it is, in sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partition {
    pub start: u64,
    pub sectors: u64,
}

impl Partition {
    pub fn offset(&self) -> u64 {
        self.start * SECTOR
    }

    pub fn bytes(&self) -> u64 {
        self.sectors * SECTOR
    }
}

/// The partitions of a disk of `sectors` sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub system: Partition,
    /// None on a stick: it carries the system and keeps nothing.
    pub data: Option<Partition>,
    /// GRUB for UEFI: the last megabytes of the disk.
    pub efi: Partition,
}

/// The smallest disk the system and a little data fit on, in sectors:
/// the system partition and as much again, and the one for UEFI.
pub const SMALLEST_DISK: u64 = FIRST_PARTITION + 2 * SYSTEM_SECTORS + EFI_SECTORS;

/// Where an MBR stops counting: it has 32 bits for a sector.
pub const MBR_END: u64 = u32::MAX as u64;

/// What an MBR calls a Linux partition, and an EFI system partition.
const LINUX: u8 = 0x83;
pub const EFI_SYSTEM: u8 = 0xEF;

impl Layout {
    /// A hard disk with an MBR: the system, then data to the end. An MBR
    /// counts sectors in 32 bits, so the data stops at 2 TiB on a larger
    /// disk.
    pub fn disk(sectors: u64) -> Option<Layout> {
        Layout::up_to(sectors.min(MBR_END))
    }

    /// The same, up to the sector `end`, whatever table lists it.
    pub fn up_to(end: u64) -> Option<Layout> {
        if end < SMALLEST_DISK {
            return None;
        }
        let data_start = FIRST_PARTITION + SYSTEM_SECTORS;
        let efi_start = end - EFI_SECTORS;
        Some(Layout {
            system: Partition {
                start: FIRST_PARTITION,
                sectors: SYSTEM_SECTORS,
            },
            data: Some(Partition {
                start: data_start,
                sectors: efi_start - data_start,
            }),
            efi: Partition {
                start: efi_start,
                sectors: EFI_SECTORS,
            },
        })
    }

    /// A stick, or its image: the system from the first megabyte on, then
    /// GRUB for UEFI at the end.
    pub fn stick(sectors: u64) -> Option<Layout> {
        let end = sectors.min(MBR_END);
        if end <= FIRST_PARTITION + EFI_SECTORS {
            return None;
        }
        let efi_start = end - EFI_SECTORS;
        Some(Layout {
            system: Partition {
                start: FIRST_PARTITION,
                sectors: efi_start - FIRST_PARTITION,
            },
            data: None,
            efi: Partition {
                start: efi_start,
                sectors: EFI_SECTORS,
            },
        })
    }

    /// The partition table, as bytes 440 to 511 of the first sector: a
    /// disk signature, the four entries, and the mark that ends an MBR.
    /// The boot code before it is GRUB's to write (`grub.rs`).
    pub fn table(&self) -> [u8; 72] {
        let mut table = [0u8; 72];
        // A disk signature, for tools that want one.
        table[0..4].copy_from_slice(b"SAUL");

        // The system partition is the active one: some BIOSes of the
        // netbook's years refuse to boot a disk that has none. It is
        // always the first: GRUB looks for its files on partition 1.
        let mut entries = vec![entry(self.system, LINUX, true)];
        if let Some(data) = self.data {
            entries.push(entry(data, LINUX, false));
        }
        entries.push(entry(self.efi, EFI_SYSTEM, false));
        for (i, bytes) in entries.iter().enumerate() {
            table[6 + i * 16..22 + i * 16].copy_from_slice(bytes);
        }

        table[70] = 0x55;
        table[71] = 0xAA;
        table
    }
}

/// Where the table starts in the first sector.
pub const TABLE_AT: usize = 440;

pub fn entry(partition: Partition, kind: u8, active: bool) -> [u8; 16] {
    // Past what cylinders, heads and sectors can say: every tool then
    // goes by the sector numbers after them.
    const CHS_LIMIT: [u8; 3] = [0xFE, 0xFF, 0xFF];

    let mut entry = [0u8; 16];
    entry[0] = if active { 0x80 } else { 0x00 };
    entry[1..4].copy_from_slice(&CHS_LIMIT);
    entry[4] = kind;
    entry[5..8].copy_from_slice(&CHS_LIMIT);
    // An MBR counts in 32 bits, which its layouts keep to (`MBR_END`).
    entry[8..12].copy_from_slice(&(partition.start as u32).to_le_bytes());
    entry[12..16].copy_from_slice(&(partition.sectors as u32).to_le_bytes());
    entry
}

/// The partitions an MBR's table lists, in its order; empty entries left
/// out. `sector` is the disk's first.
pub fn partitions_in(sector: &[u8; 512]) -> Vec<(u8, Partition)> {
    slots_in(sector)
        .into_iter()
        .map(|(_, kind, partition)| (kind, partition))
        .collect()
}

/// The same, each with the number of the entry it is in (from 1), which
/// is what the kernel calls it by: an empty entry before it counts.
pub fn slots_in(sector: &[u8; 512]) -> Vec<(u32, u8, Partition)> {
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return Vec::new();
    }
    (0..4)
        .filter_map(|i| {
            let entry = &sector[446 + i * 16..462 + i * 16];
            let kind = entry[4];
            let start = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]);
            let sectors = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]);
            let partition = Partition {
                start: u64::from(start),
                sectors: u64::from(sectors),
            };
            (kind != 0 && sectors != 0).then_some((i as u32 + 1, kind, partition))
        })
        .collect()
}

/// The device of partition `number` of disk `name`: `sda1`, but
/// `nvme0n1p1`, as the kernel names them.
pub fn partition_name(disk: &str, number: u32) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{disk}p{number}")
    } else {
        format!("{disk}{number}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The netbook's disk: 488,397,168 sectors, "250 GB".
    const NETBOOK: u64 = 488_397_168;

    #[test]
    fn a_hard_disk_has_the_system_then_the_data_to_its_end() {
        let layout = Layout::disk(NETBOOK).unwrap();
        assert_eq!(layout.system.start, 2048);
        assert_eq!(layout.system.bytes(), 512 << 20);
        let data = layout.data.unwrap();
        assert_eq!(data.start, layout.system.start + layout.system.sectors);
        // then GRUB for UEFI, which ends where the disk does.
        assert_eq!(data.start + data.sectors, layout.efi.start);
        assert_eq!(layout.efi.bytes(), 34 << 20);
        assert_eq!(layout.efi.start + layout.efi.sectors, NETBOOK);
    }

    #[test]
    fn a_disk_too_small_for_both_has_no_layout() {
        assert!(Layout::disk(SMALLEST_DISK - 1).is_none());
        assert!(Layout::disk(SMALLEST_DISK).is_some());
    }

    #[test]
    fn a_disk_past_two_tebibytes_stops_where_the_table_can_count() {
        let layout = Layout::disk(8 << 32).unwrap();
        let efi = layout.efi;
        assert_eq!(efi.start + efi.sectors, MBR_END);
        // A GPT has no such end.
        let efi = Layout::up_to(8 << 32).unwrap().efi;
        assert_eq!(efi.start + efi.sectors, 8 << 32);
    }

    #[test]
    fn a_stick_is_the_system_and_grub_for_uefi() {
        let layout = Layout::stick(256 * 2048).unwrap();
        assert_eq!(layout.system.start, 2048);
        assert_eq!(layout.system.sectors, (255 - 34) * 2048);
        assert_eq!(layout.efi.start, (256 - 34) * 2048);
        assert!(layout.data.is_none());
        assert!(Layout::stick(35 * 2048).is_none());
        assert!(Layout::stick(36 * 2048).is_some());
    }

    #[test]
    fn the_table_reads_back_as_it_was_written() {
        let layout = Layout::disk(NETBOOK).unwrap();
        let mut sector = [0u8; 512];
        sector[TABLE_AT..].copy_from_slice(&layout.table());

        let found = partitions_in(&sector);
        assert_eq!(found.len(), 3);
        assert_eq!(found[0], (0x83, layout.system));
        assert_eq!(found[1], (0x83, layout.data.unwrap()));
        assert_eq!(found[2], (0xEF, layout.efi));
        // The system partition is the active one, and only it.
        assert_eq!(sector[446], 0x80);
        assert_eq!(sector[462], 0x00);
    }

    #[test]
    fn a_sector_without_the_mark_has_no_partitions() {
        let mut sector = [0u8; 512];
        sector[446 + 4] = 0x83;
        sector[446 + 12] = 1;
        assert!(partitions_in(&sector).is_empty());
    }

    #[test]
    fn partitions_are_named_as_the_kernel_names_them() {
        assert_eq!(partition_name("sda", 1), "sda1");
        assert_eq!(partition_name("vdb", 2), "vdb2");
        assert_eq!(partition_name("nvme0n1", 1), "nvme0n1p1");
    }
}

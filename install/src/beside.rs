//! Saule Linux beside another system on the same disk.
//!
//! What is worked out here, before anything is written: whether there is
//! room, whose it is, how much Saule Linux can have, and what the disk's
//! table becomes. Then, in an order in which the other system starts at
//! every moment of it (`make`, and the last steps in `target.rs`):
//!
//! 1. its partition's file system is made shorter (`shrink`), when free
//!    space alone is not enough;
//! 2. a copy of the disk's table as it was is put in the room that is now
//!    free, before the system's partition, where no partition has it
//!    ([`Mark`]): it says too which partitions are Saule Linux's;
//! 3. the table is changed (`table.rs`) and read back;
//! 4. Saule Linux is written into its own partitions;
//! 5. and only then the start of the computer is changed: with UEFI a file
//!    in a folder of its own beside the others' and an entry in the
//!    firmware's list, with a BIOS the code in the first sector, whose old
//!    code is kept and is what the menu's other entry starts.

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::disks::{self, FileSystem};
use crate::gpt::{crc32, random_guid};
use crate::grub::Grub;
use crate::layout::{Partition, DATA_LABEL, SECTOR, SYSTEM_LABEL};
use crate::shrink;
use crate::sys::Mounted;
use crate::table::{Change, Kind, Part, Table, Wanted, MB};

const GB: u64 = 1 << 30;

/// The least Saule Linux is given: itself, an update of itself, a few apps.
pub const LEAST: u64 = 8 * GB;
/// Free space of this much is used as it is, with nobody's partition made
/// smaller.
const COMFORTABLE: u64 = 40 * GB;
/// What the other system keeps free at the least.
const KEPT_FREE: u64 = 6 * GB;

fn refuse<T>(why: impl Into<String>) -> io::Result<T> {
    Err(io::Error::other(why.into()))
}

// ---------------------------------------------------------------------------
// Which partitions are Saule Linux's, on a disk it shares
// ---------------------------------------------------------------------------

/// What is kept in the megabyte before the system's partition: from its
/// end, so GRUB for a BIOS has its beginning.
const MARK_LENGTH: u64 = 64 * 1024;
const MAGIC: &[u8; 16] = b"SAULE-BESIDE-01\n";
/// How much of the disk's start is kept: an MBR, or a GPT with its entries
/// as long as they ever are.
const TABLE_START: usize = 64 * SECTOR as usize;
const TABLE_END: usize = 33 * SECTOR as usize;

/// The partitions of a Saule Linux that shares its disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ours {
    pub system: Part,
    pub data: Part,
}

/// The mark of the change of `whole`'s table that gives these places to
/// Saule Linux.
fn mark(whole: &File, sectors: u64, system: Partition, data: Partition) -> io::Result<Vec<u8>> {
    let mut mark = MAGIC.to_vec();
    for number in [system.start, system.sectors, data.start, data.sectors] {
        mark.extend_from_slice(&number.to_le_bytes());
    }
    let mut start = vec![0u8; TABLE_START];
    whole.read_exact_at(&mut start, 0)?;
    let mut end = vec![0u8; TABLE_END];
    whole.read_exact_at(&mut end, (sectors - 33) * SECTOR)?;
    mark.extend(start);
    mark.extend(end);
    let sum = crc32(&mark);
    mark.extend_from_slice(&sum.to_le_bytes());
    mark.resize(MARK_LENGTH as usize, 0);
    Ok(mark)
}

fn read_mark(whole: &File, system: Partition) -> Option<(Partition, Partition)> {
    let mut mark = vec![0u8; MARK_LENGTH as usize];
    whole.read_exact_at(&mut mark, system.offset().checked_sub(MARK_LENGTH)?).ok()?;
    let length = MAGIC.len() + 32 + TABLE_START + TABLE_END;
    let sum = u32::from_le_bytes(mark[length..length + 4].try_into().ok()?);
    if !mark.starts_with(MAGIC) || crc32(&mark[..length]) != sum {
        return None;
    }
    let number = |i: usize| u64::from_le_bytes(mark[16 + i * 8..24 + i * 8].try_into().unwrap());
    Some((
        Partition { start: number(0), sectors: number(1) },
        Partition { start: number(2), sectors: number(3) },
    ))
}

/// The disk's first sector as it was before Saule Linux: what started the
/// other system.
fn old_first(whole: &File, system: Partition) -> Option<[u8; 512]> {
    read_mark(whole, system)?;
    let mut first = [0u8; 512];
    let at = system.offset() - MARK_LENGTH + MAGIC.len() as u64 + 32;
    whole.read_exact_at(&mut first, at).ok()?;
    Some(first)
}

/// Saule Linux's partitions, where it was put beside another system.
pub fn ours(whole: &File, table: &Table) -> Option<Ours> {
    table.parts().iter().find_map(|part| {
        let (system, data) = read_mark(whole, part.place)?;
        let at = |place: Partition| table.parts().iter().copied().find(|part| part.place == place);
        (system == part.place).then_some(Ours {
            system: *part,
            data: at(data)?,
        })
    })
}

/// Whether the disk `whole` has a Saule Linux that shares it.
pub fn shares(whole: &mut File, sectors: u64) -> Option<Ours> {
    let table = Table::read(whole, sectors).ok()?;
    ours(whole, &table)
}

// ---------------------------------------------------------------------------
// Who else is on the disk
// ---------------------------------------------------------------------------

/// The names of the other systems on the disk: "Windows", "Ubuntu".
pub fn others(whole: &mut File, sectors: u64) -> Vec<String> {
    let Ok(table) = Table::read(whole, sectors) else {
        return Vec::new();
    };
    let ours = ours(whole, &table);
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !names.contains(&name) {
            names.push(name);
        }
    };
    let mut linux = false;
    for part in table.parts() {
        if ours.is_some_and(|ours| *part == ours.system || *part == ours.data) || part.is_extended() {
            continue;
        }
        match disks::file_system_at(whole, part.place.offset()) {
            Some(FileSystem::Ntfs) if !is_recovery(part) => add("Windows".into()),
            Some(FileSystem::Ext(label)) if label != SYSTEM_LABEL && label != DATA_LABEL => {
                match shrink::name_in(whole, part.place) {
                    Some(name) => add(name),
                    None => linux = true,
                }
            }
            Some(FileSystem::Linux) => linux = true,
            // Encrypted by Windows: no file system to be seen.
            None if part.kind == Kind::Gpt(WINDOWS_DATA) => add("Windows".into()),
            _ => {}
        }
    }
    // A Linux whose name can't be read, and none that can.
    if linux && !names.iter().any(|name| name != "Windows") {
        names.push("Linux".into());
    }
    names
}

/// Basic data: EBD0A0A2-B9E5-4433-87C0-68B6B72699C7.
const WINDOWS_DATA: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];
/// Windows recovery: DE94BBA4-06D1-4D40-A16A-BFD50179D6AC.
const WINDOWS_RECOVERY: [u8; 16] = [
    0xA4, 0xBB, 0x94, 0xDE, 0xD1, 0x06, 0x40, 0x4D, 0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC,
];

fn is_recovery(part: &Part) -> bool {
    matches!(part.kind, Kind::Mbr(0x27)) || part.kind == Kind::Gpt(WINDOWS_RECOVERY)
}

// ---------------------------------------------------------------------------
// The room there is
// ---------------------------------------------------------------------------

/// What Saule Linux can have of a disk, in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    pub least: u64,
    pub most: u64,
    pub usual: u64,
    /// What is divided between the two: the other's partition and the free
    /// space behind it. 0 when free space is enough.
    pub shared: u64,
    /// The partition that gets smaller, when one does.
    from: Option<Part>,
    /// The first sector after the free space, or where it will be.
    end: u64,
}

impl Room {
    /// The lines the installer's window reads.
    pub fn line(&self) -> String {
        format!("room\t{}\t{}\t{}\t{}", self.least, self.most, self.usual, self.shared)
    }

    /// What is to be changed for Saule Linux to have `bytes`.
    fn wanted(&self, bytes: u64) -> io::Result<Wanted> {
        if bytes < self.least || bytes > self.most {
            return refuse("There is less free space than before. Choose the size again.");
        }
        let sectors = bytes / SECTOR / MB * MB;
        let room = Partition {
            start: self.end - sectors,
            sectors,
        };
        let shorter = match self.from {
            Some(part) if room.start < part.end() => Some((part.number, room.start - part.place.start)),
            _ => None,
        };
        Ok(Wanted { shorter, room })
    }
}

/// How Saule Linux can be put beside what is on the disk, `sectors` long;
/// or a sentence that says why it can't. `uefi`: how this computer was
/// started, which the disk has to be started by as well.
pub fn room(whole: &mut File, sectors: u64, uefi: bool) -> io::Result<Room> {
    let table = Table::read(whole, sectors)?;
    startable(&table, uefi)?;
    let (table, had) = match ours(whole, &table) {
        // Saule Linux's own partitions, to be written anew.
        Some(ours) => {
            let gone = table.without(&[ours.system.number, ours.data.number])?;
            (gone, Some(ours))
        }
        None => (table, None),
    };
    if let Some(ours) = had {
        let bytes = (ours.data.end() - (ours.system.place.start - MB)) * SECTOR;
        return Ok(Room {
            least: bytes,
            most: bytes,
            usual: bytes,
            shared: 0,
            from: None,
            end: ours.data.end(),
        });
    }
    if !table.has_room_for_two() {
        return refuse("The disk has as many partitions as its kind of partition table can list.");
    }

    let gaps = table.gaps();
    let largest = gaps.iter().copied().max_by_key(|gap| gap.sectors);
    let of_gap = |gap: Partition| {
        let bytes = gap.bytes();
        Room {
            least: LEAST.min(bytes),
            most: bytes,
            usual: bytes,
            shared: 0,
            from: None,
            end: gap.start + gap.sectors,
        }
    };
    if let Some(gap) = largest.filter(|gap| gap.bytes() >= COMFORTABLE) {
        return Ok(of_gap(gap));
    }

    // The partitions that could give some, the largest first: what is
    // wrong with that one is what there is to say if none can.
    let mut could: Vec<Part> = table
        .parts()
        .iter()
        .filter(|part| !part.is_efi() && !part.is_extended() && !part.is_logical() && !is_recovery(part))
        .filter(|part| part.place.bytes() >= LEAST + KEPT_FREE)
        .copied()
        .collect();
    could.sort_by_key(|part| std::cmp::Reverse(part.place.sectors));
    let mut why = None;
    let mut best: Option<Room> = None;
    for part in could {
        if part.kind == Kind::Mbr(0x42) {
            why.get_or_insert_with(|| io::Error::other("This kind of partition can't be made smaller."));
            continue;
        }
        match shrink::least(whole, part.place) {
            Ok(least) => {
                let room = beside_part(&part, least.bytes, &gaps);
                if room.most >= LEAST && best.as_ref().is_none_or(|best| room.most > best.most) {
                    best = Some(room);
                }
            }
            Err(error) => {
                why.get_or_insert(error);
            }
        }
    }
    let gap = largest.filter(|gap| gap.bytes() >= LEAST).map(of_gap);
    match (best, gap, why) {
        (Some(best), Some(gap), _) if gap.most >= best.most => Ok(gap),
        (Some(best), _, _) => Ok(best),
        (None, Some(gap), _) => Ok(gap),
        (None, None, Some(why)) => Err(why),
        (None, None, None) => refuse(format!(
            "There isn't enough free space. Free at least {} GB in the other system, then try again.",
            (LEAST + KEPT_FREE) / GB
        )),
    }
}

/// A disk is started the way it is laid out for, and only that way finds
/// both systems.
fn startable(table: &Table, uefi: bool) -> io::Result<()> {
    if uefi && !table.is_gpt() {
        return refuse("The other system starts in Legacy (BIOS) mode. In the firmware's settings, start the USB stick in Legacy mode, then try again.");
    }
    if !uefi && table.is_gpt() {
        return refuse("The other system starts in UEFI mode. In the firmware's settings, start the USB stick in UEFI mode, then try again.");
    }
    if uefi && !table.parts().iter().any(Part::is_efi) {
        return refuse("The disk has no EFI system partition.");
    }
    Ok(())
}

/// The room when `part`, of which `used` bytes are the least it takes,
/// gives some.
fn beside_part(part: &Part, used: u64, gaps: &[Partition]) -> Room {
    let after = gaps
        .iter()
        .find(|gap| gap.start >= part.end() && gap.start - part.end() < MB)
        .copied();
    let end = after.map_or(part.end() / MB * MB, |gap| gap.start + gap.sectors);
    // A tenth more than is in it now, and some to go on with.
    let keeps = (used + used / 10 + KEPT_FREE).next_multiple_of(MB * SECTOR);
    let first = (part.place.offset() + keeps).next_multiple_of(MB * SECTOR);
    let most = (end * SECTOR).saturating_sub(first);
    Room {
        least: LEAST.min(most),
        most,
        usual: (most / 2).max(LEAST).min(most) / GB * GB,
        shared: end * SECTOR - part.place.offset(),
        from: Some(*part),
        end,
    }
}

// ---------------------------------------------------------------------------
// Made
// ---------------------------------------------------------------------------

/// Saule Linux's partitions made on the disk, `bytes` for it in all.
/// `step` is told how far along moving the other system's files is.
/// Nothing that starts the computer is touched.
pub fn make(
    whole: &mut File,
    sectors: u64,
    uefi: bool,
    bytes: u64,
    step: &mut dyn FnMut(u32),
) -> io::Result<Ours> {
    let room = room(whole, sectors, uefi)?;
    let table = Table::read(whole, sectors)?;
    if let Some(ours) = ours(whole, &table) {
        return Ok(ours);
    }
    let wanted = room.wanted(bytes)?;
    // Everything that can be found wrong is, before the first write.
    let change = table.change(&wanted, [random_guid()?, random_guid()?])?;
    if let Some((number, length)) = wanted.shorter {
        let Some(part) = table.part(number) else {
            return refuse("The partition is no longer there.");
        };
        shrink::shrink(whole, part.place, length * SECTOR, step)?;
    }
    commit(whole, sectors, &table, &change, wanted.shorter.map(|(number, _)| number))
}

/// The table changed on the disk, its copy put by first, and read back.
fn commit(whole: &mut File, sectors: u64, table: &Table, change: &Change, shorter: Option<u32>) -> io::Result<Ours> {
    let (system, data) = (change.system, change.data);
    let mark = mark(whole, sectors, system.place, data.place)?;
    whole.write_all_at(&mark, system.place.offset() - MARK_LENGTH)?;
    whole.sync_all()?;
    change.write(whole)?;

    let except: Vec<u32> = shorter.into_iter().collect();
    let now = Table::read(whole, sectors)?;
    if !table.kept_in(&now, &except) {
        return refuse("The disk did not keep what was written to it. Check the other system before using this disk.");
    }
    match ours(whole, &now) {
        Some(ours) => Ok(ours),
        None => refuse("The disk's new partitions did not appear."),
    }
}

/// Saule Linux taken off a disk it shares: its partitions become free
/// space. What starts the computer has been given back by then
/// (`target::remove`).
pub fn unmake(whole: &mut File, sectors: u64) -> io::Result<()> {
    let table = Table::read(whole, sectors)?;
    let Some(ours) = ours(whole, &table) else {
        return refuse("Saule Linux doesn't share this disk.");
    };
    let numbers = [ours.system.number, ours.data.number];
    let without = table.without(&numbers)?;
    without.write(whole)?;
    let gone = [ours.system, ours.data];
    let now = Table::read(whole, sectors)?;
    if now.parts() != without.parts() || now.parts().iter().any(|part| gone.contains(part)) {
        return refuse("The disk did not keep what was written to it.");
    }
    // The mark, and how the two file systems begin.
    whole.write_all_at(&vec![0; MARK_LENGTH as usize], ours.system.place.offset() - MARK_LENGTH)?;
    for part in gone {
        whole.write_all_at(&[0; 4096], part.place.offset())?;
    }
    whole.sync_all()
}

// ---------------------------------------------------------------------------
// What starts the computer
// ---------------------------------------------------------------------------

/// Where on the system's partition the other systems' part of GRUB's
/// configuration is, which an update keeps, and the first sector that
/// started them.
pub const OTHERS: &str = "grub/others.cfg";
pub const OLD_FIRST: &str = "grub/other.mbr";

/// The menu is shown with another system in it, and for this long.
const SHOWN: &str = "set timeout_style=menu\nset timeout=5\n";

/// The other systems' entries at the end of GRUB's configuration on the
/// system's partition, `target`, and by themselves beside it, for when the
/// configuration is written again.
fn list(target: &Path, text: &str) -> io::Result<()> {
    let config = target.join("grub/grub.cfg");
    let mut whole = fs::read_to_string(&config)?;
    if let Ok(old) = fs::read_to_string(target.join(OTHERS)) {
        whole = whole.trim_end_matches(&old).to_string();
    }
    fs::write(target.join(OTHERS), text)?;
    let part = config.with_extension("cfg.new");
    fs::write(&part, whole + text)?;
    File::open(&part)?.sync_all()?;
    fs::rename(&part, &config)?;
    File::open(target)?.sync_all()
}

/// GRUB for a BIOS, in the megabyte before the system's partition; the
/// first sector's code, which leads to it, last. `target` is the system's
/// partition, mounted, where the code that was there is kept.
pub fn start_by_bios(whole: &mut File, grub: &Grub, ours: &Ours, names: &[String], target: &Path) -> io::Result<()> {
    let at = ours.system.place.start - MB + u64::from(ours.system.is_logical());
    let mut first = [0u8; 512];
    whole.read_exact_at(&mut first, 0)?;
    if Grub::leads_to(&first) == at {
        // Written again: the code there is Saule Linux's own already.
        match old_first(whole, ours.system.place) {
            Some(old) => first[..440].copy_from_slice(&old[..440]),
            None => return refuse("What started the other system could not be found."),
        }
    }
    let kept = target.join(OLD_FIRST);
    fs::write(&kept, first)?;
    File::open(&kept)?.sync_all()?;
    let title = names.join(", ");
    let entry = format!(
        "export disk\nmenuentry \"{}\" --unrestricted {{\n    set system=$root\n    set root=$disk\n    chainloader ($system)/{OLD_FIRST}\n}}\n",
        quoted(&title)
    );
    list(target, &format!("{SHOWN}{entry}"))?;
    grub.write_beside(whole, at)
}

/// A name in GRUB's configuration: without what would end it.
fn quoted(name: &str) -> String {
    name.chars().filter(|c| !matches!(c, '"' | '\\' | '$' | '\n')).collect()
}

/// Saule Linux's folder on the EFI system partition, and GRUB in it.
pub const FOLDER: &str = "EFI/saule";

pub fn loader(bits: u32) -> &'static str {
    if bits == 32 {
        "\\EFI\\saule\\grubia32.efi"
    } else {
        "\\EFI\\saule\\grubx64.efi"
    }
}

/// GRUB for UEFI in a folder of its own on the EFI system partition
/// `esp`, which the systems there share; nothing else on it is changed.
/// The other systems' own files are what the menu starts.
pub fn start_by_uefi(
    esp: &Path,
    program: &Path,
    bits: u32,
    system_id: &str,
    esp_id: &str,
    names: &[String],
    target: &Path,
) -> io::Result<()> {
    let mounted = Mounted::fat(esp, Path::new("/run/saule/efi"))?;
    into_folder(mounted.path(), program, bits, system_id)?;
    let entries = loaders(mounted.path(), names);
    let mut text = String::from(SHOWN);
    for (name, file) in entries {
        text.push_str(&format!(
            "menuentry \"{}\" --unrestricted {{\n    search --no-floppy --fs-uuid --set=root {esp_id}\n    chainloader {file}\n}}\n",
            quoted(&name)
        ));
    }
    list(target, &text)?;
    mounted.unmount()
}

fn into_folder(esp: &Path, program: &Path, bits: u32, system_id: &str) -> io::Result<()> {
    let folder = esp.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let name = loader(bits).rsplit('\\').next().unwrap_or_default();
    let put = |name: &str, bytes: &[u8]| -> io::Result<()> {
        let part = folder.join(format!("{name}.new"));
        let written = fs::write(&part, bytes)
            .and_then(|()| File::open(&part)?.sync_all())
            .and_then(|()| fs::rename(&part, folder.join(name)));
        if written.is_err() {
            let _ = fs::remove_file(&part);
            return refuse("The EFI system partition is full. Free some space on it in the other system, then try again.");
        }
        Ok(())
    };
    put(name, &fs::read(program)?)?;
    let find = format!(
        "search --no-floppy --fs-uuid --set=root {system_id}\nset prefix=($root)/grub\nconfigfile /grub/grub.cfg\n"
    );
    put("grub.cfg", find.as_bytes())
}

/// What starts each of the other systems, by the folders of the EFI
/// system partition mounted at `esp`: Windows' boot manager, or a Linux's
/// GRUB (by way of `shim`, where it has one).
fn loaders(esp: &Path, names: &[String]) -> Vec<(String, String)> {
    const PROGRAMS: [&str; 5] = ["shimx64.efi", "grubx64.efi", "systemd-bootx64.efi", "shimia32.efi", "grubia32.efi"];
    let folder = |path: &Path| -> Vec<String> {
        let mut found: Vec<String> = fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    };
    let root = esp.join("EFI");
    let linux: Vec<&String> = names.iter().filter(|name| *name != "Windows").collect();
    let (mut windows, mut rest) = (Vec::new(), Vec::new());
    for name in folder(&root) {
        let lower = name.to_ascii_lowercase();
        if lower == "saule" || lower == "boot" {
            continue;
        }
        if lower == "microsoft" {
            // By the letters FAT keeps, whichever case.
            let boot = folder(&root.join(&name)).into_iter().find(|f| f.eq_ignore_ascii_case("boot"));
            let Some(boot) = boot else { continue };
            let found = folder(&root.join(&name).join(&boot))
                .into_iter()
                .find(|file| file.eq_ignore_ascii_case("bootmgfw.efi"));
            if let Some(file) = found {
                windows.push(("Windows".to_string(), format!("/EFI/{name}/{boot}/{file}")));
            }
            continue;
        }
        let files = folder(&root.join(&name));
        let found = PROGRAMS.iter().find_map(|program| files.iter().find(|file| file.eq_ignore_ascii_case(program)));
        if let Some(file) = found {
            // Its own name where there is one Linux; the folder's
            // otherwise: "ubuntu", "fedora".
            let called = match linux.as_slice() {
                [one] => (*one).clone(),
                _ => {
                    let mut letters = name.chars();
                    letters.next().map_or(name.clone(), |c| c.to_uppercase().chain(letters).collect())
                }
            };
            rest.push((called, format!("/EFI/{name}/{file}")));
        }
    }
    windows.extend(rest);
    windows
}

/// The first sector's code given back to the system that had it. One that
/// has written its own there since keeps it.
pub fn give_back_first(whole: &mut File, ours: &Ours) -> io::Result<()> {
    let at = ours.system.place.start - MB + u64::from(ours.system.is_logical());
    let mut first = [0u8; 512];
    whole.read_exact_at(&mut first, 0)?;
    if Grub::leads_to(&first) != at {
        return Ok(());
    }
    let Some(old) = old_first(whole, ours.system.place) else {
        return refuse("What started the other system could not be found.");
    };
    whole.write_all_at(&old[..440], 0)?;
    whole.sync_all()
}

/// Saule Linux's folder off the EFI system partition.
pub fn give_back_folder(esp: &Path) -> io::Result<()> {
    let mounted = Mounted::fat(esp, Path::new("/run/saule/efi"))?;
    match fs::remove_dir_all(mounted.path().join(FOLDER)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    mounted.unmount()
}

/// Whether the EFI system partition at `place` is one made here (its name,
/// `scripts/mkgrub.sh`, and its length), and so nobody else's.
pub fn is_own_esp(whole: &File, place: Partition) -> bool {
    let mut first = [0u8; 512];
    whole.read_exact_at(&mut first, place.offset()).is_ok()
        && &first[71..82] == b"SAULE-EFI  "
        && place.sectors <= crate::layout::EFI_SECTORS
}

/// The number GRUB finds a FAT file system by.
pub fn fat_id(partition: &File) -> io::Result<String> {
    let mut first = [0u8; 512];
    partition.read_exact_at(&mut first, 0)?;
    // FAT32 has it further on than FAT16, whose table is counted in 16 bits.
    let at = if first[22] == 0 && first[23] == 0 { 67 } else { 39 };
    let id = u32::from_le_bytes(first[at..at + 4].try_into().unwrap());
    Ok(format!("{:04X}-{:04X}", id >> 16, id & 0xFFFF))
}

/// The same for an ext file system: its UUID.
pub fn ext_id(partition: &File) -> io::Result<String> {
    let mut id = [0u8; 16];
    partition.read_exact_at(&mut id, 1024 + 0x68)?;
    let hex: Vec<String> = id.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        hex[..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..].concat()
    ))
}

#[cfg(test)]
#[path = "beside_tests.rs"]
mod tests;

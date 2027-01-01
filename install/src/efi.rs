//! A boot entry for the disk in the UEFI firmware's own list.
//!
//! A stick is started from `EFI/BOOT/BOOTX64.EFI` (or `BOOTIA32.EFI`) on
//! its EFI system partition, the path every firmware tries on a drive that
//! can be taken out. Many firmwares do not try it on a drive built in: a
//! tablet's (the Acer Iconia's, by Insyde) lists the eMMC only through an
//! entry in its own variables, where Windows had put "Windows Boot
//! Manager". Wiped of Windows, the disk was in no entry, and in no menu.
//!
//! So the disk gets an entry, "Saule Linux", first in the order the
//! firmware boots in: a `Boot####` variable naming the EFI system
//! partition (by its GUID in a GPT, by the disk's signature and the
//! partition's place in an MBR) and
//! the file on it for the firmware's width, 32 or 64 bits; and `BootOrder`
//! with its number first. The variables are files under efivarfs.
//!
//! Acer's firmware (Insyde) goes further: on a built-in disk it starts
//! only the file Windows boots from, `EFI/Microsoft/Boot/bootmgfw.efi`,
//! whatever the entries say, and otherwise reports "no bootable device".
//! So [`as_windows`] puts GRUB there as well, as the firmware's width
//! wants it, and the entry names that file.
//!
//! On a machine started by a BIOS, or with no way to the firmware's
//! variables, there is nothing to do: [`register`] says why and the disk
//! still boots where the firmware looks for itself.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::io::AsRawFd;
use std::path::Path;

const EFI: &str = "/sys/firmware/efi";
const VARIABLES: &str = "/sys/firmware/efi/efivars";
/// The GUID every boot variable is under.
const GLOBAL: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const NAME: &str = "Saule Linux";

/// Kept across starts, and seen by the firmware's boot and run time.
const ATTRIBUTES: u32 = 0x7;
/// An entry the firmware may boot.
const ACTIVE: u32 = 0x1;
/// A file's mark that keeps it from being written (`chattr +i`).
const IMMUTABLE: libc::c_long = 0x10;

/// A partition, as an MBR lists it: its place (from 1), first sector and
/// length in sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub number: u32,
    pub start: u64,
    pub sectors: u64,
}

/// The disk's signature and its EFI system partition, from the MBR in
/// `first` (the disk's first sector).
pub fn system_partition(first: &[u8; 512]) -> Option<(u32, Place)> {
    if first[510] != 0x55 || first[511] != 0xAA {
        return None;
    }
    let signature = u32::from_le_bytes(first[440..444].try_into().ok()?);
    (0..4).find_map(|i| {
        let entry = &first[446 + i * 16..462 + i * 16];
        let start = u32::from_le_bytes(entry[8..12].try_into().ok()?);
        let sectors = u32::from_le_bytes(entry[12..16].try_into().ok()?);
        (entry[4] == 0xEF && sectors > 0).then_some((
            signature,
            Place {
                number: i as u32 + 1,
                start: u64::from(start),
                sectors: u64::from(sectors),
            },
        ))
    })
}

/// The file Windows' boot manager is: the one file some firmwares start
/// on a built-in disk.
pub const WINDOWS: &str = "\\EFI\\Microsoft\\Boot\\bootmgfw.efi";
const MOUNTED_AT: &str = "/run/saule/efi";

/// The firmware's width: 32 bits (a Bay Trail tablet's) or 64.
pub fn bits() -> u32 {
    fs::read_to_string(format!("{EFI}/fw_platform_size"))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(64)
}

/// A path of the EFI system partition, as the firmware writes it, under
/// the folder it is mounted at.
fn under(at: &Path, file: &str) -> std::path::PathBuf {
    at.join(file.trim_start_matches('\\').replace('\\', "/"))
}

/// Copy GRUB for this firmware to Windows' boot manager's place on the
/// EFI system partition `device`. What it did, for the log.
pub fn as_windows(device: &Path) -> String {
    let copy = || -> io::Result<()> {
        crate::sys::wait_for(device)?;
        let mounted = crate::sys::Mounted::fat(device, Path::new(MOUNTED_AT))?;
        let to = under(mounted.path(), WINDOWS);
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::copy(under(mounted.path(), loader(bits())), &to)?;
        mounted.unmount()
    };
    match copy() {
        Ok(()) => format!("GRUB also at {WINDOWS}"),
        Err(e) => format!("GRUB not copied to {WINDOWS}: {e}"),
    }
}

/// The file the firmware starts, for its width.
pub fn loader(bits: u32) -> &'static str {
    if bits == 32 {
        "\\EFI\\BOOT\\BOOTIA32.EFI"
    } else {
        "\\EFI\\BOOT\\BOOTX64.EFI"
    }
}

/// An `EFI_LOAD_OPTION`: active, named `name`, starting `file` on the
/// MBR partition `place` of the disk signed `signature`.
/// What tells the firmware which disk and partition: the partition's own
/// GUID in a GPT, the disk's signature in an MBR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signed {
    Mbr(u32),
    Gpt([u8; 16]),
}

/// Whether the firmware that started this machine is UEFI.
pub fn uefi() -> bool {
    Path::new(EFI).is_dir()
}

pub fn load_option(name: &str, signed: Signed, place: Place, file: &str) -> Vec<u8> {
    let mut path = Vec::new();
    // Hard drive media device path: the partition.
    path.extend_from_slice(&[0x04, 0x01, 42, 0]);
    path.extend_from_slice(&place.number.to_le_bytes());
    path.extend_from_slice(&place.start.to_le_bytes());
    path.extend_from_slice(&place.sectors.to_le_bytes());
    match signed {
        Signed::Mbr(signature) => {
            let mut disk = [0u8; 16];
            disk[..4].copy_from_slice(&signature.to_le_bytes());
            path.extend_from_slice(&disk);
            // An MBR, signed with four bytes.
            path.extend_from_slice(&[0x01, 0x01]);
        }
        Signed::Gpt(unique) => {
            path.extend_from_slice(&unique);
            // A GPT, signed with the partition's GUID.
            path.extend_from_slice(&[0x02, 0x02]);
        }
    }
    // File path media device path: the file on it.
    let file = utf16(file);
    let length = (4 + file.len()) as u16;
    path.extend_from_slice(&[0x04, 0x04]);
    path.extend_from_slice(&length.to_le_bytes());
    path.extend_from_slice(&file);
    // The end of the path.
    path.extend_from_slice(&[0x7F, 0xFF, 0x04, 0x00]);

    let mut option = Vec::new();
    option.extend_from_slice(&ACTIVE.to_le_bytes());
    option.extend_from_slice(&(path.len() as u16).to_le_bytes());
    option.extend_from_slice(&utf16(name));
    option.extend_from_slice(&path);
    option
}

/// UTF-16, little-endian, with the nul that ends it.
fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

/// The name an option has, if it is a load option.
fn option_name(option: &[u8]) -> Option<String> {
    let rest = option.get(6..)?;
    let units: Vec<u16> = rest
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|&unit| unit != 0)
        .collect();
    String::from_utf16(&units).ok()
}

/// Whether an option is Saule Linux's, on the partition `unique`.
fn leads_to(option: &[u8], unique: [u8; 16]) -> bool {
    option_name(option).as_deref() == Some(NAME) && option.windows(16).any(|part| part == unique)
}

/// `BootOrder` with `number` first, and nowhere else.
pub fn order_with_first(order: &[u8], number: u16) -> Vec<u8> {
    let mut out = number.to_le_bytes().to_vec();
    for pair in order.chunks_exact(2) {
        let each = u16::from_le_bytes([pair[0], pair[1]]);
        if each != number {
            out.extend_from_slice(&pair[..2]);
        }
    }
    out
}

/// Put the disk whose first sector is `first` in the firmware's list,
/// first. What was done, or why nothing was, in a line.
pub fn register(disk: &mut std::fs::File, file: &str) -> String {
    if !uefi() {
        return "started by a BIOS: no entry needed".into();
    }
    let Some(found) = crate::gpt::entries(disk).into_iter().find(|entry| entry.system) else {
        return "no EFI system partition in the table".into();
    };
    let place = Place {
        number: found.number,
        start: found.partition.start,
        sectors: found.partition.sectors,
    };
    let signed = match found.unique {
        Some(unique) => Signed::Gpt(unique),
        None => {
            let mut first = [0u8; 512];
            use std::io::{Read, Seek, SeekFrom};
            if disk.seek(SeekFrom::Start(0)).and_then(|_| disk.read_exact(&mut first)).is_err() {
                return "the disk's first sector can't be read".into();
            }
            match system_partition(&first) {
                Some((signature, _)) => Signed::Mbr(signature),
                None => return "no EFI system partition in the table".into(),
            }
        }
    };
    if let Err(e) = reach_variables() {
        return format!("the firmware's variables can't be reached: {e}");
    }
    let option = load_option(NAME, signed, place, file);
    match write_entry(&option) {
        Ok(number) => format!("entry Boot{number:04X} \"{NAME}\" first, {file}"),
        Err(e) => format!("the entry could not be written: {e}"),
    }
}

/// Take Saule Linux's entry out of the firmware's list, for the system
/// that is next in it to start, if it is for the EFI partition `unique`:
/// it may lead to a Saule Linux on another disk. What was done, in a line.
pub fn forget(unique: [u8; 16]) -> String {
    if !uefi() {
        return "started by a BIOS: no entry to take away".into();
    }
    if let Err(e) = reach_variables() {
        return format!("the firmware's variables can't be reached: {e}");
    }
    let ours = (0..=0x100u16).find(|number| {
        fs::read(variable(&format!("Boot{number:04X}")))
            .is_ok_and(|held| held.get(4..).is_some_and(|option| leads_to(option, unique)))
    });
    let Some(number) = ours else {
        return "no entry".into();
    };
    let order = fs::read(variable("BootOrder")).unwrap_or_default();
    let rest: Vec<u8> = order_with_first(order.get(4..).unwrap_or(&[]), number).split_off(2);
    let done = write_variable("BootOrder", &rest).and_then(|()| {
        let path = variable(&format!("Boot{number:04X}"));
        may_change(&path)?;
        fs::remove_file(path)
    });
    match done {
        Ok(()) => format!("entry Boot{number:04X} taken away"),
        Err(e) => format!("the entry could not be taken away: {e}"),
    }
}

/// efivarfs, mounted where the kernel puts it, if it is not already.
fn reach_variables() -> io::Result<()> {
    if fs::read_dir(VARIABLES)?.next().is_some() {
        return Ok(());
    }
    let source = std::ffi::CString::new("efivarfs").unwrap();
    let target = std::ffi::CString::new(VARIABLES).unwrap();
    // SAFETY: plain strings, no data.
    let done = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            source.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    if done != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn variable(name: &str) -> String {
    format!("{VARIABLES}/{name}-{GLOBAL}")
}

/// The option as `Boot####`: ours again where there is one, else the
/// first number free; then `BootOrder` with it first. Its number.
fn write_entry(option: &[u8]) -> io::Result<u16> {
    let mut free = None;
    let mut ours = None;
    for number in 0..=0xFFFFu16 {
        let name = variable(&format!("Boot{number:04X}"));
        match fs::read(&name) {
            Ok(held) => {
                if held.get(4..).and_then(option_name).as_deref() == Some(NAME) {
                    ours = Some(number);
                    break;
                }
            }
            Err(_) => {
                if free.is_none() {
                    free = Some(number);
                }
                // Numbers are taken from 0 up; well past the last one,
                // there are no more to find.
                if number > 0x100 {
                    break;
                }
            }
        }
    }
    let number = ours.or(free).ok_or_else(|| io::Error::other("no free entry"))?;
    write_variable(&format!("Boot{number:04X}"), option)?;
    let order = fs::read(variable("BootOrder")).unwrap_or_default();
    let order = order.get(4..).unwrap_or(&[]);
    write_variable("BootOrder", &order_with_first(order, number))?;
    Ok(number)
}

/// Take off the mark that keeps a variable from being written (the kernel
/// marks each immutable), if it is there.
fn may_change(path: &str) -> io::Result<()> {
    if Path::new(path).exists() {
        let file = File::open(path)?;
        let mut flags: libc::c_long = 0;
        // SAFETY: the flags of an open file, into a long.
        unsafe {
            if libc::ioctl(file.as_raw_fd(), libc::FS_IOC_GETFLAGS, &mut flags) == 0 {
                flags &= !IMMUTABLE;
                libc::ioctl(file.as_raw_fd(), libc::FS_IOC_SETFLAGS, &flags);
            }
        }
    }
    Ok(())
}

/// A variable written whole, in one write as efivarfs wants it.
fn write_variable(name: &str, data: &[u8]) -> io::Result<()> {
    let path = variable(name);
    may_change(&path)?;
    let mut whole = ATTRIBUTES.to_le_bytes().to_vec();
    whole.extend_from_slice(data);
    let mut file = File::options().write(true).create(true).truncate(false).open(&path)?;
    file.write_all(&whole)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;

    #[test]
    fn the_system_partition_is_found_in_the_table() {
        let layout = Layout::disk(61_071_360).unwrap();
        let mut first = [0u8; 512];
        first[440..].copy_from_slice(&layout.table());
        let (signature, place) = system_partition(&first).unwrap();
        assert_eq!(signature, u32::from_le_bytes(*b"SAUL"));
        assert_eq!(place.number, 3);
        assert_eq!(place.start, layout.efi.start);
        assert_eq!(place.sectors, layout.efi.sectors);
    }

    #[test]
    fn a_load_option_is_laid_out_as_uefi_says() {
        let place = Place { number: 3, start: 100, sectors: 50 };
        let option = load_option("Saule Linux", Signed::Mbr(0x4C554153), place, loader(32));
        assert_eq!(&option[..4], &[1, 0, 0, 0]);
        let path_length = u16::from_le_bytes([option[4], option[5]]) as usize;
        let name = utf16("Saule Linux");
        assert_eq!(&option[6..6 + name.len()], &name[..]);
        let path = &option[6 + name.len()..];
        assert_eq!(path.len(), path_length);
        // The partition, then the file, then the end.
        assert_eq!(&path[..4], &[4, 1, 42, 0]);
        assert_eq!(&path[4..8], &3u32.to_le_bytes());
        assert_eq!(&path[24..28], &0x4C554153u32.to_le_bytes());
        assert_eq!(&path[40..42], &[1, 1]);
        assert_eq!(&path[42..44], &[4, 4]);
        assert_eq!(&path[path.len() - 4..], &[0x7F, 0xFF, 4, 0]);
        assert_eq!(option_name(&option).as_deref(), Some("Saule Linux"));

        let guid = [7u8; 16];
        let option = load_option("Saule Linux", Signed::Gpt(guid), place, loader(32));
        let path = &option[6 + name.len()..];
        assert_eq!(&path[24..40], &guid);
        assert_eq!(&path[40..42], &[2, 2]);
    }

    #[test]
    fn only_the_entry_of_the_disk_itself_is_taken_away() {
        let place = Place { number: 1, start: 2048, sectors: 204_800 };
        let ours = load_option(NAME, Signed::Gpt([7; 16]), place, "\\EFI\\saule\\grubx64.efi");
        assert!(leads_to(&ours, [7; 16]));
        assert!(!leads_to(&ours, [8; 16]));
        let place = Place { number: 1, start: 2048, sectors: 204_800 };
        assert!(!leads_to(&load_option("Windows Boot Manager", Signed::Gpt([7; 16]), place, WINDOWS), [7; 16]));
    }

    #[test]
    fn the_order_has_the_entry_first_once() {
        let order = [1u8, 0, 3, 0, 0, 0];
        assert_eq!(order_with_first(&order, 3), vec![3, 0, 1, 0, 0, 0]);
    }
}

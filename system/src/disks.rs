//! Drives that are plugged in: a USB stick, a card, an external disk.
//!
//! Mounting takes root, so it is done here. Every couple of seconds the
//! kernel's list of disks is looked at; each partition of a disk that
//! came by USB (or says it can be taken out), and isn't one the system
//! itself is on, is mounted under `/run/media`, by its label where it
//! has one, for the session's account to read and write. A drive pulled
//! out is unmounted; one asked to be ejected is flushed and unmounted
//! first, and left alone until it has been pulled.
//!
//! How it stands, in `disks`, a line a mounted drive, tabs between:
//!
//!   drive  DEVICE  WHERE  LABEL  BYTES  FILESYSTEM
//!
//! And in `volumes`, for Disk Utility, every disk there is and what is on
//! it, the system's own too; and a drive being erased, and how that went:
//!
//!   disk  NAME    MODEL   BYTES  REMOVABLE  SYSTEM     (1 or 0 each)
//!   part  DEVICE  DISK    BYTES  FILESYSTEM  LABEL  WHERE  FREE
//!   job   DEVICE  erasing|done|failed  WHAT
//!
//! The requests: `eject DEVICE` (`sdb1`); `mount DEVICE`, one ejected
//! mounted again; `erase DEVICE fat32|ext4 NAME`, a drive that can be
//! taken out (never one the system is on) made empty, as that file
//! system, called that.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::files;

const MEDIA: &str = "/run/media";

/// The file systems tried, in order, for a drive that doesn't say.
const KINDS: [&str; 4] = ["vfat", "exfat", "ntfs3", "ext4"];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mounted {
    at: PathBuf,
    label: String,
    bytes: u64,
    kind: String,
}

/// How many looks a partition that will not mount is tried at.
const TRIES: u8 = 3;

#[derive(Default)]
struct State {
    mounted: HashMap<String, Mounted>,
    /// Ejected, and still plugged in: not to be mounted again.
    ejected: HashSet<String>,
    /// Partitions that would not mount as anything known (a partition of
    /// another system's, one with no file system), and how many times
    /// each was tried: after [`TRIES`], not again while it stays plugged
    /// in. Asking every look fills the kernel's log with each file
    /// system's refusal; asking a few times allows for a drive that is
    /// not ready the moment it appears.
    refused: HashMap<String, u8>,
    /// Drives being erased, or erased: how it went, and a word on it.
    jobs: HashMap<String, (String, String)>,
    /// What `volumes` last said, not to say it again unchanged.
    listed: Vec<String>,
}

#[derive(Clone)]
pub struct Disks {
    state: Arc<Mutex<State>>,
}

pub fn start(owner: Option<(u32, u32)>) -> Disks {
    let disks = Disks {
        state: Arc::new(Mutex::new(State::default())),
    };
    let _ = fs::create_dir_all(MEDIA);
    files::say("disks", &[]);

    let watching = disks.clone();
    std::thread::spawn(move || loop {
        watching.look(owner);
        std::thread::sleep(Duration::from_secs(2));
    });
    disks
}

impl Disks {
    pub fn ask(&self, word: &str, rest: &str) {
        match word {
            "eject" => {
                let device = rest.trim();
                let Ok(mut state) = self.state.lock() else {
                    return;
                };
                if let Some(mounted) = state.mounted.remove(device) {
                    // SAFETY: a plain system call.
                    unsafe { libc::sync() };
                    unmount(&mounted.at, false);
                    state.ejected.insert(device.to_string());
                }
                say(&state);
                list(&mut state);
            }
            "mount" => {
                let device = rest.trim();
                let Ok(mut state) = self.state.lock() else {
                    return;
                };
                state.ejected.remove(device);
                state.refused.remove(device);
            }
            "erase" => self.erase(rest),
            _ => {}
        }
    }

    /// `DEVICE fat32|ext4 NAME`: the drive emptied, as that, called
    /// that. Only a drive that can be taken out, and not while it is
    /// being erased already; done on a thread of its own, the drive kept
    /// from being mounted until it is.
    fn erase(&self, rest: &str) {
        let mut words = rest.trim().splitn(3, ' ');
        let device = words.next().unwrap_or("").to_string();
        let format = words.next().unwrap_or("").to_string();
        let name = words.next().unwrap_or("").to_string();
        let Some((tool, arguments)) = formatter(&device, &format, &name) else {
            eprintln!("saule-system: will not erase `{device}` as `{format}`");
            return;
        };
        if !removable_partitions().contains(&device) {
            eprintln!("saule-system: `{device}` is not a drive that can be erased");
            return;
        }
        {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state
                .jobs
                .get(&device)
                .is_some_and(|(how, _)| how == "erasing")
            {
                return;
            }
            if let Some(mounted) = state.mounted.remove(&device) {
                // SAFETY: a plain system call.
                unsafe { libc::sync() };
                unmount(&mounted.at, false);
            }
            state.ejected.insert(device.clone());
            state
                .jobs
                .insert(device.clone(), ("erasing".into(), String::new()));
            say(&state);
            list(&mut state);
        }
        let working = self.clone();
        std::thread::spawn(move || {
            let ran = run_tool(tool, &arguments);
            let Ok(mut state) = working.state.lock() else {
                return;
            };
            state.ejected.remove(&device);
            state.refused.remove(&device);
            let how = match ran {
                Ok(()) => ("done".to_string(), String::new()),
                Err(why) => ("failed".to_string(), why),
            };
            state.jobs.insert(device, how);
            list(&mut state);
        });
    }

    /// Mount what has come, forget what has gone.
    fn look(&self, owner: Option<(u32, u32)>) {
        let present = removable_partitions();
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let before = state.mounted.clone();

        let gone: Vec<String> = state
            .mounted
            .keys()
            .filter(|device| !present.contains(*device))
            .cloned()
            .collect();
        for device in gone {
            if let Some(mounted) = state.mounted.remove(&device) {
                unmount(&mounted.at, true);
            }
        }
        state.ejected.retain(|device| present.contains(device));
        state.refused.retain(|device, _| present.contains(device));

        for device in &present {
            if state.mounted.contains_key(device)
                || state.ejected.contains(device)
                || state
                    .refused
                    .get(device)
                    .is_some_and(|tries| *tries >= TRIES)
            {
                continue;
            }
            let told = describe(device);
            if told.label.starts_with("SAULE") {
                continue;
            }
            let taken: Vec<&Path> = state.mounted.values().map(|m| m.at.as_path()).collect();
            let at = Path::new(MEDIA).join(place_name(&told.label, device, &taken));
            if let Some(kind) = mount(device, &at, &told.kind, owner) {
                state.mounted.insert(
                    device.clone(),
                    Mounted {
                        at,
                        label: told.label,
                        bytes: size_of(device),
                        kind,
                    },
                );
            } else {
                *state.refused.entry(device.clone()).or_default() += 1;
            }
        }

        if state.mounted != before {
            say(&state);
        }
        list(&mut state);
    }
}

/// The program that makes `format` on `device`, and what it is given:
/// FAT32 named in capitals, at most 11 of them; ext4 at most 16. Nil for
/// a format not known, or a device's name that is not one.
fn formatter(device: &str, format: &str, name: &str) -> Option<(&'static str, Vec<String>)> {
    let plain = !device.is_empty()
        && device.chars().all(|c| c.is_ascii_alphanumeric())
        && (device.starts_with("sd") || device.starts_with("mmcblk"));
    if !plain {
        return None;
    }
    let path = format!("/dev/{device}");
    match format {
        "fat32" => {
            let mut label: String = name
                .to_uppercase()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '_' || *c == '-')
                .take(11)
                .collect();
            if label.trim().is_empty() {
                label = "UNTITLED".into();
            }
            Some((
                "mkdosfs",
                vec!["-F".into(), "32".into(), "-n".into(), label, path],
            ))
        }
        "ext4" => {
            let mut label: String = name
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '_' || *c == '-')
                .take(16)
                .collect();
            if label.trim().is_empty() {
                label = "Untitled".into();
            }
            Some((
                "mke2fs",
                vec![
                    "-t".into(),
                    "ext4".into(),
                    "-F".into(),
                    "-L".into(),
                    label,
                    path,
                ],
            ))
        }
        _ => None,
    }
}

/// Run `tool` (looked for where BusyBox puts its programs) with
/// `arguments`, no shell between: what it said when it failed.
fn run_tool(tool: &str, arguments: &[String]) -> Result<(), String> {
    let found = ["/usr/sbin", "/usr/bin", "/sbin", "/bin"]
        .iter()
        .map(|dir| Path::new(dir).join(tool))
        .find(|path| path.exists())
        .ok_or_else(|| format!("{tool} is not on this system"))?;
    let out = std::process::Command::new(found)
        .args(arguments)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&out.stderr);
        Err(said.lines().last().unwrap_or("").trim().to_string())
    }
}

/// Write `volumes` when it says something new.
fn list(state: &mut State) {
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    let mut lines = volumes(&mounts);
    let mut jobs: Vec<String> = state
        .jobs
        .iter()
        .map(|(device, (how, what))| format!("job\t{device}\t{how}\t{what}"))
        .collect();
    jobs.sort();
    lines.extend(jobs);
    if lines != state.listed {
        files::say("volumes", &lines);
        state.listed = lines;
    }
}

/// Every disk the kernel has, and the partitions on each.
fn volumes(mounts: &str) -> Vec<String> {
    let system = system_disks(mounts);
    let removable = removable_partitions();
    let mut names: Vec<String> = fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            ["sd", "mmcblk", "nvme", "vd"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
        .collect();
    names.sort();
    let mut lines = Vec::new();
    for name in names {
        let path = Path::new("/sys/block").join(&name);
        let model = ["device/model", "device/name"]
            .iter()
            .find_map(|file| fs::read_to_string(path.join(file)).ok())
            .map(|text| text.trim().replace('\t', " "))
            .unwrap_or_default();
        let bytes = size_of(&name);
        if bytes == 0 {
            continue;
        }
        let mut parts: Vec<String> = fs::read_dir(&path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|part| part.starts_with(&name) && part != &name)
            .collect();
        parts.sort();
        let can_go = removable
            .iter()
            .any(|part| disk_of(part) == name || *part == name);
        lines.push(format!(
            "disk\t{name}\t{model}\t{bytes}\t{}\t{}",
            u8::from(can_go),
            u8::from(system.contains(&name))
        ));
        if parts.is_empty() {
            parts.push(name.clone());
        }
        for part in parts {
            let (at, kind_mounted) = mounted_at(mounts, &part);
            let told = describe(&part);
            let kind = if kind_mounted.is_empty() {
                told.kind
            } else {
                kind_mounted
            };
            let free = if at.is_empty() { -1 } else { free_at(&at) };
            lines.push(format!(
                "part\t{part}\t{name}\t{}\t{kind}\t{}\t{at}\t{free}",
                size_of(&part),
                told.label
            ));
        }
    }
    lines
}

/// Where `device` is mounted, and as what, from `/proc/mounts` (which
/// writes a space in a path as `\040`); empty when it is not.
fn mounted_at(mounts: &str, device: &str) -> (String, String) {
    let wanted = format!("/dev/{device}");
    for line in mounts.lines() {
        let mut fields = line.split(' ');
        if fields.next() == Some(wanted.as_str()) {
            let at = fields.next().unwrap_or("").replace("\\040", " ");
            let kind = fields.next().unwrap_or("").to_string();
            return (at, kind);
        }
    }
    (String::new(), String::new())
}

/// How many bytes are free at the mount point `at`.
fn free_at(at: &str) -> i64 {
    let Ok(path) = CString::new(at) else {
        return -1;
    };
    // SAFETY: statvfs fills the struct it is given.
    unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut info) != 0 {
            return -1;
        }
        (info.f_bavail as i64).saturating_mul(info.f_frsize as i64)
    }
}

fn say(state: &State) {
    let mut lines: Vec<String> = state
        .mounted
        .iter()
        .map(|(device, m)| {
            format!(
                "drive\t{device}\t{}\t{}\t{}\t{}",
                m.at.display(),
                m.label,
                m.bytes,
                m.kind
            )
        })
        .collect();
    lines.sort();
    files::say("disks", &lines);
}

/// What a partition says of itself.
#[derive(Debug, Default, PartialEq, Eq)]
struct Told {
    label: String,
    kind: String,
}

fn describe(device: &str) -> Told {
    use std::io::Read;
    let mut start = [0u8; 2048];
    let read =
        fs::File::open(format!("/dev/{device}")).and_then(|mut file| file.read_exact(&mut start));
    let mut told = match read {
        Ok(()) => sniff(&start),
        Err(_) => return Told::default(),
    };
    // A FAT drive renamed by Windows or a Mac keeps its new name in the
    // root folder, the boot sector still saying "NO NAME".
    if told.kind == "vfat" && told.label.is_empty() {
        if let Some(at) = fat_root(&start) {
            use std::io::{Seek, SeekFrom};
            let mut root = [0u8; 4096];
            let read = fs::File::open(format!("/dev/{device}")).and_then(|mut file| {
                file.seek(SeekFrom::Start(at))?;
                file.read_exact(&mut root)
            });
            if read.is_ok() {
                told.label = volume_entry(&root);
            }
        }
    }
    told
}

/// Where a FAT file system's root folder starts, in bytes, from its boot
/// sector: after the reserved sectors and the FATs; on FAT32 in its own
/// cluster.
fn fat_root(start: &[u8]) -> Option<u64> {
    let word = |at: usize| u16::from_le_bytes([start[at], start[at + 1]]) as u64;
    let long = |at: usize| {
        u32::from_le_bytes([start[at], start[at + 1], start[at + 2], start[at + 3]]) as u64
    };
    let sector = word(11);
    let cluster = start[13] as u64;
    let reserved = word(14);
    let fats = start[16] as u64;
    if sector == 0 || cluster == 0 || fats == 0 {
        return None;
    }
    let small = word(22);
    if small != 0 {
        return Some((reserved + fats * small) * sector);
    }
    let first = long(44);
    if first < 2 {
        return None;
    }
    Some((reserved + fats * long(36) + (first - 2) * cluster) * sector)
}

/// The name in a FAT root folder's volume entry (attribute 0x08, not a
/// long name's piece), "" when there is none.
fn volume_entry(root: &[u8]) -> String {
    for entry in root.chunks_exact(32) {
        match entry[0] {
            0x00 => break,
            0xe5 => continue,
            _ => {}
        }
        if entry[11] & 0x3f == 0x08 {
            return String::from_utf8_lossy(&entry[..11])
                .trim_matches(|c: char| c == ' ' || c == '\0')
                .to_string();
        }
    }
    String::new()
}

/// What the start of a partition says it is, and is called: read from
/// the file system's own first sectors, since the image has no tool that
/// tells. FAT keeps a name in its boot sector, ext in its superblock;
/// exFAT and NTFS are known for what they are, and keep their names
/// further in than is looked.
fn sniff(start: &[u8]) -> Told {
    let text = |from: usize, to: usize| {
        String::from_utf8_lossy(&start[from..to])
            .trim_matches(|c: char| c == ' ' || c == '\0')
            .to_string()
    };
    if start.len() < 2048 {
        return Told::default();
    }
    if &start[3..11] == b"EXFAT   " {
        return Told {
            label: String::new(),
            kind: "exfat".into(),
        };
    }
    if &start[3..11] == b"NTFS    " {
        return Told {
            label: String::new(),
            kind: "ntfs3".into(),
        };
    }
    // FAT32 says so at 82, and names itself at 71; FAT16 and FAT12 at 54
    // and 43. "NO NAME" is what a formatter writes for none.
    let fat = if &start[82..87] == b"FAT32" {
        Some(text(71, 82))
    } else if &start[54..57] == b"FAT" {
        Some(text(43, 54))
    } else {
        None
    };
    if let Some(label) = fat {
        return Told {
            label: if label == "NO NAME" {
                String::new()
            } else {
                label
            },
            kind: "vfat".into(),
        };
    }
    // ext2, 3 and 4: the superblock is at 1024, its magic at 56 in it and
    // the name at 120.
    if start[1024 + 56] == 0x53 && start[1024 + 57] == 0xef {
        return Told {
            label: text(1024 + 120, 1024 + 136),
            kind: "ext4".into(),
        };
    }
    Told::default()
}

/// The folder a drive is mounted at: its label, with what can't be in a
/// name taken out; "USB Drive" for one without; a number after it when
/// another drive already has that name.
fn place_name(label: &str, device: &str, taken: &[&Path]) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| !c.is_control() && *c != '/')
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    let base = if cleaned.is_empty() {
        "USB Drive".to_string()
    } else {
        cleaned
    };
    let free = |name: &str| !taken.iter().any(|at| at.ends_with(name));
    if free(&base) {
        return base;
    }
    (2..100)
        .map(|n| format!("{base} {n}"))
        .find(|name| free(name))
        .unwrap_or_else(|| format!("{base} {device}"))
}

/// The options a file system of `kind` is mounted with. Those that have
/// no owners of their own (FAT and its like) are given the session's
/// account as the owner of everything; FAT is also told to write out
/// promptly, since sticks are pulled without asking.
fn options(kind: &str, owner: Option<(u32, u32)>) -> String {
    let owned = owner.map(|(uid, gid)| format!("uid={uid},gid={gid}"));
    match (kind, owned) {
        ("vfat", Some(owned)) => format!("{owned},umask=022,utf8,flush"),
        ("vfat", None) => "utf8,flush".to_string(),
        ("exfat", Some(owned)) => format!("{owned},umask=022"),
        ("ntfs3", Some(owned)) => format!("{owned},umask=022"),
        _ => String::new(),
    }
}

/// Mount `/dev/DEVICE` at `at`. The kind of file system it took.
fn mount(device: &str, at: &Path, said: &str, owner: Option<(u32, u32)>) -> Option<String> {
    fs::create_dir_all(at).ok()?;
    let source = CString::new(format!("/dev/{device}")).ok()?;
    let target = CString::new(at.as_os_str().as_encoded_bytes()).ok()?;
    let said = match said {
        "ntfs" => "ntfs3",
        "ext2" | "ext3" => "ext4",
        other => other,
    };
    let mut kinds: Vec<&str> = KINDS.to_vec();
    if let Some(known) = KINDS.iter().position(|kind| *kind == said) {
        kinds.swap(0, known);
    }

    for kind in kinds {
        let (Ok(kind_c), Ok(data)) = (CString::new(kind), CString::new(options(kind, owner)))
        else {
            continue;
        };
        let flags = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOATIME;
        // SAFETY: every pointer is to a NUL-terminated string that outlives
        // the call.
        let done = unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                kind_c.as_ptr(),
                flags,
                data.as_ptr().cast(),
            )
        };
        if done == 0 {
            // A file system with owners of its own (ext4) is the
            // session's to write in at its top, as a stick's is expected
            // to be.
            if options(kind, owner).is_empty() {
                if let Some((uid, gid)) = owner {
                    // SAFETY: as above.
                    unsafe { libc::chown(target.as_ptr(), uid, gid) };
                }
            }
            return Some(kind.to_string());
        }
    }
    let _ = fs::remove_dir(at);
    None
}

fn unmount(at: &Path, gone: bool) {
    let Ok(target) = CString::new(at.as_os_str().as_encoded_bytes()) else {
        return;
    };
    // A drive already pulled is let go of whatever still has it open.
    let flags = if gone { libc::MNT_DETACH } else { 0 };
    // SAFETY: a NUL-terminated path that outlives the calls.
    unsafe {
        if libc::umount2(target.as_ptr(), flags) != 0 && !gone {
            libc::umount2(target.as_ptr(), libc::MNT_DETACH);
        }
    }
    let _ = fs::remove_dir(at);
}

fn size_of(device: &str) -> u64 {
    let sectors = fs::read_to_string(format!("/sys/class/block/{device}/size"))
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(0);
    sectors * 512
}

/// The partitions of every disk that can be taken out, by the kernel's
/// names (`sdb1`); a disk with no partitions is its own.
fn removable_partitions() -> Vec<String> {
    let system = system_disks(&fs::read_to_string("/proc/mounts").unwrap_or_default());
    let mut found = Vec::new();
    let Ok(disks) = fs::read_dir("/sys/block") else {
        return found;
    };
    for disk in disks.flatten() {
        let name = disk.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("sd") || name.starts_with("mmcblk")) || system.contains(&name) {
            continue;
        }
        let path = disk.path();
        let removable = fs::read_to_string(path.join("removable")).is_ok_and(|r| r.trim() == "1");
        let by_usb =
            fs::canonicalize(&path).is_ok_and(|real| real.to_string_lossy().contains("/usb"));
        let has_medium = fs::read_to_string(path.join("size")).is_ok_and(|s| s.trim() != "0");
        if !(removable || by_usb) || !has_medium {
            continue;
        }
        let mut parts: Vec<String> = fs::read_dir(&path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|part| part.starts_with(&name) && part != &name)
            .collect();
        parts.sort();
        if parts.is_empty() {
            found.push(name);
        } else {
            found.extend(parts);
        }
    }
    found
}

/// The disks the system itself is on, from `/proc/mounts`: whatever is
/// mounted outside `/run/media` from a `/dev/sd…` or `/dev/mmcblk…`.
fn system_disks(mounts: &str) -> HashSet<String> {
    mounts
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let device = fields.next()?.strip_prefix("/dev/")?;
            let at = fields.next()?;
            (!at.starts_with(MEDIA)).then(|| disk_of(device))
        })
        .collect()
}

/// The disk a partition is on: `sda2` is on `sda`, `mmcblk0p1` on
/// `mmcblk0`.
fn disk_of(partition: &str) -> String {
    // A card's own name ends in a number, and its partitions add `p` and
    // another.
    if partition.starts_with("mmcblk") {
        return match partition.rfind('p') {
            Some(at) if at > 6 => partition[..at].to_string(),
            _ => partition.to_string(),
        };
    }
    partition
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_partition_says_what_it_is_and_is_called() {
        let mut fat32 = vec![0u8; 2048];
        fat32[82..90].copy_from_slice(b"FAT32   ");
        fat32[71..82].copy_from_slice(b"PHOTOS 2024");
        assert_eq!(
            sniff(&fat32),
            Told {
                label: "PHOTOS 2024".into(),
                kind: "vfat".into()
            }
        );

        let mut fat16 = vec![0u8; 2048];
        fat16[54..62].copy_from_slice(b"FAT16   ");
        fat16[43..54].copy_from_slice(b"NO NAME    ");
        assert_eq!(
            sniff(&fat16),
            Told {
                label: String::new(),
                kind: "vfat".into()
            }
        );

        // Renamed by Windows: the name in the root folder only.
        let mut boot = vec![0u8; 2048];
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = 8;
        boot[14..16].copy_from_slice(&32u16.to_le_bytes());
        boot[16] = 2;
        boot[36..40].copy_from_slice(&1000u32.to_le_bytes());
        boot[44..48].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(fat_root(&boot), Some((32 + 2 * 1000) * 512));
        let mut root = vec![0u8; 4096];
        root[0] = 0xe5;
        root[32..43].copy_from_slice(b"FOO     TXT");
        root[32 + 11] = 0x20;
        root[64..75].copy_from_slice(b"STICK      ");
        root[64 + 11] = 0x08;
        assert_eq!(volume_entry(&root), "STICK");
        assert_eq!(volume_entry(&vec![0u8; 4096]), "");

        let mut ext = vec![0u8; 2048];
        ext[1024 + 56] = 0x53;
        ext[1024 + 57] = 0xef;
        ext[1024 + 120..1024 + 126].copy_from_slice(b"backup");
        assert_eq!(
            sniff(&ext),
            Told {
                label: "backup".into(),
                kind: "ext4".into()
            }
        );

        let mut exfat = vec![0u8; 2048];
        exfat[3..11].copy_from_slice(b"EXFAT   ");
        assert_eq!(sniff(&exfat).kind, "exfat");
        assert_eq!(sniff(&vec![0u8; 2048]), Told::default());
        assert_eq!(sniff(&[0u8; 10]), Told::default());
    }

    #[test]
    fn a_drive_is_mounted_under_its_label_or_a_name_for_one_without() {
        let none: [&Path; 0] = [];
        assert_eq!(place_name("PHOTOS", "sdb1", &none), "PHOTOS");
        assert_eq!(place_name("", "sdb1", &none), "USB Drive");
        assert_eq!(place_name("../etc", "sdb1", &none), "etc");
        let taken = [
            Path::new("/run/media/USB Drive"),
            Path::new("/run/media/USB Drive 2"),
        ];
        assert_eq!(place_name(" ", "sdc1", &taken), "USB Drive 3");
    }

    #[test]
    fn file_systems_without_owners_are_given_the_session_s() {
        assert_eq!(
            options("vfat", Some((100, 100))),
            "uid=100,gid=100,umask=022,utf8,flush"
        );
        assert_eq!(
            options("exfat", Some((100, 100))),
            "uid=100,gid=100,umask=022"
        );
        assert_eq!(options("ext4", Some((100, 100))), "");
        assert_eq!(options("vfat", None), "utf8,flush");
    }

    #[test]
    fn a_drive_is_erased_only_as_a_known_format_with_a_fitting_name() {
        let (tool, args) = formatter("sdb1", "fat32", "my stick: photos").unwrap();
        assert_eq!(tool, "mkdosfs");
        assert_eq!(args, ["-F", "32", "-n", "MY STICK PH", "/dev/sdb1"]);
        let (tool, args) = formatter("sdb1", "ext4", "").unwrap();
        assert_eq!(tool, "mke2fs");
        assert_eq!(args, ["-t", "ext4", "-F", "-L", "Untitled", "/dev/sdb1"]);
        assert!(formatter("sdb1", "ntfs", "x").is_none());
        assert!(formatter("../sda", "fat32", "x").is_none());
        assert!(formatter("sda1;rm", "fat32", "x").is_none());
        assert!(formatter("loop0", "fat32", "x").is_none());
    }

    #[test]
    fn where_a_partition_is_mounted_is_read_spaces_and_all() {
        let mounts = "/dev/sda2 / ext4 rw 0 0\n/dev/sdb1 /run/media/My\\040Stick vfat rw 0 0\n";
        assert_eq!(
            mounted_at(mounts, "sdb1"),
            ("/run/media/My Stick".into(), "vfat".into())
        );
        assert_eq!(mounted_at(mounts, "sda2"), ("/".into(), "ext4".into()));
        assert_eq!(mounted_at(mounts, "sdc1"), (String::new(), String::new()));
    }

    #[test]
    fn the_system_s_own_disks_are_not_drives() {
        let mounts = "none / rootfs rw 0 0\n/dev/sda2 /data ext4 rw 0 0\n\
                      /dev/sdb1 /run/media/PHOTOS vfat rw 0 0\n/dev/mmcblk0p2 /data2 ext4 rw 0 0\n";
        let system = system_disks(mounts);
        assert!(system.contains("sda"));
        assert!(system.contains("mmcblk0"));
        assert!(!system.contains("sdb"));
        assert_eq!(disk_of("sdb1"), "sdb");
        assert_eq!(disk_of("sdc"), "sdc");
        assert_eq!(disk_of("mmcblk1p3"), "mmcblk1");
        assert_eq!(disk_of("mmcblk1"), "mmcblk1");
    }
}

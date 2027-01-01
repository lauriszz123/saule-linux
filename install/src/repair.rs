//! A Saule Linux that doesn't start, put right from the stick; and the
//! password of one, when it is forgotten. The person's files are not
//! touched by any of it.
//!
//! [`repair`] does all there is to do in one go, as somebody whose
//! computer doesn't start can't say which it is:
//!
//! 1. both file systems checked, and what is wrong in them mended;
//! 2. the system: an update that never came up is taken back to the
//!    version before it (`update.rs` keeps that until the new one has shown
//!    a screen); one whose files are damaged is written again from the
//!    stick;
//! 3. what starts it: GRUB, and the firmware's entry (`target::Starter`).
//!
//! What it did is said in a line for the installer's window: `repaired
//! VERSION`, with `back` or `again` after it.
//!
//! **The password** ([`password`]). The disk is not encrypted, so whoever
//! can start this computer from a stick can read it, and could put
//! another password there by hand. This does it in a few seconds. It is
//! only done from a stick (init starts the installer, as root, from one),
//! and it is not hidden: what checks the password is simply another, and
//! the old one no longer unlocks.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::answers::Answers;
use crate::beside;
use crate::disks::{self, Contents, Disk};
use crate::layout::{DATA_LABEL, SYSTEM_LABEL};
use crate::menu;
use crate::sys::Mounted;
use crate::target::{self, partition_device, say, Medium, Starter, System};
use crate::update::{PREVIOUS, STARTED_FROM};

const TARGET_AT: &str = "/run/saule/target";
const DATA_AT: &str = "/run/saule/target-data";

fn refuse<T>(why: &str) -> io::Result<T> {
    Err(io::Error::other(why))
}

const NOT_THERE: &str = "This disk has no Saule Linux on it.";

/// The disk called `name` with a Saule Linux on it, and its two
/// partitions.
fn installed(name: &str) -> io::Result<(Disk, PathBuf, PathBuf)> {
    let disk = target::chosen(name)?;
    let device = |label: &str| {
        disks::labelled_partition(&disk, label).map(|(number, _)| partition_device(&disk, number))
    };
    match (disk.contents, device(SYSTEM_LABEL), device(DATA_LABEL)) {
        (Contents::System, Some(system), Some(data)) => Ok((disk, system, data)),
        _ => refuse(NOT_THERE),
    }
}

/// What is on the disk called `name`, for the installer to say: a line
/// each, `version`, `person`, `password yes|no`, `keyboard LAYOUT` (a new
/// password is typed in the layout it will be asked for in).
pub fn about(name: &str) -> io::Result<()> {
    let (_, system, data) = installed(name)?;
    if let Ok(mounted) = Mounted::new(&system, Path::new(TARGET_AT), true) {
        if let Some(version) = version_on(mounted.path()) {
            say(&format!("version {version}"));
        }
        mounted.unmount()?;
    }
    if let Ok(mounted) = Mounted::new(&data, Path::new(TARGET_AT), true) {
        let account = mounted.path().join("account");
        let person = fs::read_to_string(account.join("name")).unwrap_or_default();
        if let Some(person) = person.lines().next().map(str::trim).filter(|name| !name.is_empty()) {
            say(&format!("person {person}"));
        }
        let kept = account.join("password").is_file();
        say(&format!("password {}", if kept { "yes" } else { "no" }));
        let system = mounted.path().join("system");
        let layout = fs::read_to_string(system.join("session/keyboard"))
            .or_else(|_| fs::read_to_string(system.join("keyboard")))
            .unwrap_or_default();
        if let Some(layout) = layout.lines().next().filter(|layout| !layout.trim().is_empty()) {
            say(&format!("keyboard {}", layout.trim()));
        }
        mounted.unmount()?;
    }
    Ok(())
}

/// The version on the system partition: as it says, or by its apps'
/// folder, on one installed before it said.
fn version_on(target: &Path) -> Option<String> {
    let said = fs::read_to_string(target.join("version")).unwrap_or_default();
    if !said.trim().is_empty() {
        return Some(said.trim().to_string());
    }
    let mut names: Vec<String> = fs::read_dir(target.join("disk"))
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.ends_with(".new"))
        .collect();
    names.sort();
    names.pop()
}

pub fn repair(name: &str, from: Option<&Path>) -> io::Result<()> {
    say("plan prepare check system boot");
    say("step prepare");
    let (disk, system_device, data_device) = installed(name)?;
    let stick = Medium::find(from)?;
    let starter = Starter::on(stick.path())?;
    let system = System::on(stick.path())?;
    let mut whole = File::options().read(true).write(true).open(&disk.device)?;

    say("step check");
    check(&system_device)?;
    check(&data_device)?;

    say("step system");
    let target = Mounted::new(&system_device, Path::new(TARGET_AT), false)?;
    let how = mend(target.path(), &system)?;
    let version = version_on(target.path()).unwrap_or_default();
    target.unmount()?;

    say("step boot");
    let ours = beside::shares(&mut whole, disk.sectors);
    starter.put(&mut whole, &disk, ours.as_ref(), &system_device, from)?;
    starter.keep_beside(&system_device)?;
    menu::settle_on(&disk, Path::new(TARGET_AT), Path::new(DATA_AT))?;
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    say(&format!("repaired {version}{how}"));
    say("done");
    Ok(())
}

/// Have `e2fsck` go through the file system on `device`, mending what it
/// can: nobody is there to be asked about each thing, and what it asks
/// about has no better answer than its own.
fn check(device: &Path) -> io::Result<()> {
    let status = Command::new("/sbin/e2fsck")
        .args(["-f", "-y"])
        .arg(device)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    // 1: mended. 2: mended, and a mounted one would want a restart.
    match status.code() {
        Some(0..=3) => Ok(()),
        _ => refuse("The disk has errors that could not be repaired. Copy important files to another disk, then replace this one."),
    }
}

/// The system on the partition mounted at `target` made one that starts.
/// What was done, as the line for the window has it.
fn mend(target: &Path, stick: &System) -> io::Result<&'static str> {
    let previous = target.join(PREVIOUS);
    let before = fs::read_to_string(previous.join("version")).unwrap_or_default();
    let before = before.trim().to_string();
    let whole_before = !before.is_empty()
        && target.join("disk").join(&before).join("bin").is_dir()
        && STARTED_FROM.iter().all(|name| readable(&previous.join(name)));
    if whole_before {
        // The newest never showed a screen.
        for name in STARTED_FROM {
            fs::rename(previous.join(name), target.join(name))?;
        }
        fs::write(target.join("version"), format!("{before}\n"))?;
        let _ = fs::remove_dir_all(&previous);
        File::open(target)?.sync_all()?;
        return Ok(" back");
    }

    let version = version_on(target).unwrap_or_default();
    let whole = !version.is_empty()
        && target.join("disk").join(&version).join("bin").is_dir()
        && target.join("grub/grub.cfg").is_file()
        && all_readable(&target.join("disk").join(&version))
        && STARTED_FROM.iter().all(|name| readable(&target.join(name)));
    if whole {
        return Ok("");
    }
    // The stick's version instead: all of the old one away first, or there
    // may be no room for it.
    let others = fs::read(target.join(beside::OTHERS)).ok();
    for entry in fs::read_dir(target)?.flatten() {
        let _ = if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())
        } else {
            fs::remove_file(entry.path())
        };
    }
    stick.copy_to(target)?;
    if let Some(others) = others {
        fs::write(target.join(beside::OTHERS), others)?;
    }
    Ok(" again")
}

/// Whether the file at `path` can be read to its end, and is as an archive
/// or a kernel is: not empty, not only zeros, and one that is compressed
/// whole.
fn readable(path: &Path) -> bool {
    let read = || -> io::Result<bool> {
        let mut file = File::open(path)?;
        let mut buffer = vec![0u8; 1 << 20];
        let (mut length, mut something, mut start) = (0u64, false, [0u8; 2]);
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            if length == 0 && count >= 2 {
                start.copy_from_slice(&buffer[..2]);
            }
            something |= buffer[..count].iter().any(|&b| b != 0);
            length += count as u64;
        }
        if start == [0x1F, 0x8B] {
            return unpacks(path);
        }
        Ok(length > 1 << 20 && something)
    };
    read().unwrap_or(false)
}

/// Whether the compressed file at `path` is whole, by its own sum.
fn unpacks(path: &Path) -> io::Result<bool> {
    let test = Command::new("/usr/bin/busybox")
        .args(["gzip", "-t"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    // Without the tool: it was read to its end.
    Ok(test.map_or(true, |status| status.success()))
}

/// Whether every file under `folder` can be read to its end.
fn all_readable(folder: &Path) -> bool {
    let Ok(entries) = fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().all(|entry| match entry.file_type() {
        Ok(kind) if kind.is_dir() => all_readable(&entry.path()),
        Ok(kind) if kind.is_file() => {
            File::open(entry.path()).and_then(|mut file| io::copy(&mut file, &mut io::sink())).is_ok()
        }
        _ => true,
    })
}

/// A new password for the person of the Saule Linux on the disk called
/// `name`: what `answers` has of one. Nothing else of theirs changes; what
/// apps keep (their sign-ins) does not hang on it.
pub fn password(name: &str, answers: &Answers) -> io::Result<()> {
    let Some(password) = &answers.password else {
        return refuse("Enter a password.");
    };
    let (disk, _, data_device) = installed(name)?;
    let only = Answers {
        password: Some(password.clone()),
        ..Answers::default()
    };
    let data = Mounted::new(&data_device, Path::new(TARGET_AT), false)?;
    only.keep(data.path())?;
    File::open(data.path().join("account"))?.sync_all()?;
    data.unmount()?;
    menu::settle_with(&disk, Path::new(TARGET_AT), Path::new(DATA_AT))?;
    say("done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-repair-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn put(folder: &Path, file: &str, bytes: &[u8]) {
        let path = folder.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    /// A stick, and a system partition with version 2 on it.
    fn both(name: &str) -> (PathBuf, PathBuf) {
        let (stick, target) = (folder(&format!("{name}-stick")), folder(&format!("{name}-target")));
        for file in ["vmlinuz", "initramfs.cpio.gz", "grub/boot.img", "grub/core.img", "disk/1/bin/apps/files"] {
            put(&stick, file, &vec![1; 2 << 20]);
        }
        for file in ["vmlinuz", "initramfs.cpio.gz", "disk/2/bin/apps/files"] {
            put(&target, file, &vec![2; 2 << 20]);
        }
        put(&target, "grub/grub.cfg", b"set");
        put(&target, "version", b"2\n");
        (stick, target)
    }

    #[test]
    fn a_whole_system_is_left_as_it_is_and_a_damaged_one_written_again() {
        let (stick, target) = both("damaged");
        put(&target, beside::OTHERS, b"others");
        let system = System::on(&stick).unwrap();
        assert_eq!(mend(&target, &system).unwrap(), "");
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap()[0], 2);

        put(&target, "vmlinuz", b"");
        assert_eq!(mend(&target, &system).unwrap(), " again");
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap()[0], 1);
        assert_eq!(version_on(&target).as_deref(), Some("1"));
        assert_eq!(fs::read(target.join(beside::OTHERS)).unwrap(), b"others");
        assert!(!target.join("disk/2").exists());
    }

    #[test]
    fn an_update_that_never_came_up_is_taken_back() {
        let (stick, target) = both("back");
        put(&target, "disk/1/bin/apps/files", b"old");
        put(&target, "previous/vmlinuz", &vec![7; 2 << 20]);
        put(&target, "previous/initramfs.cpio.gz", &vec![7; 2 << 20]);
        put(&target, "previous/version", b"1\n");
        let system = System::on(&stick).unwrap();
        assert_eq!(mend(&target, &system).unwrap(), " back");
        assert_eq!(version_on(&target).as_deref(), Some("1"));
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap()[0], 7);
        assert!(!target.join("previous").exists());
        assert_eq!(mend(&target, &system).unwrap(), "");
    }
}

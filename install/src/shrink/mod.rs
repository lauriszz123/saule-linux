//! Another system's partition made to take less room, with everything in
//! it kept.
//!
//! The work is done by the tools of the file systems themselves, on a
//! [`Held`] copy of the partition (`held.rs`: what is there stays as it is
//! while they work). In order:
//!
//! 1. **asked first** ([`least`]): whether it can be done at all, and how
//!    small it can get. A system that was not shut down, sleeps on the
//!    disk, is encrypted or has errors is left alone, with what to do
//!    about it said;
//! 2. the tool, on the held copy: files in the way are copied to where
//!    nothing was;
//! 3. **checked whole**, by the file system's own checker, as it will be;
//! 4. what is held is written ([`ntfs`] and [`ext4`] each say in what
//!    order, and why the power can go at any moment of it);
//! 5. read back, and checked once more.
//!
//! The partition itself is made shorter afterwards, by the caller: until
//! then the file system is only shorter than the partition it is in, which
//! both kinds allow.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::fuse::Served;
use crate::held::{Free, Held, BLOCK};
use crate::layout::{Partition, SECTOR};

mod ext4;
mod journal;
mod ntfs;
mod redo;

/// Where the held copy is mounted.
const PLACE: &str = "/run/saule/held";

/// The most that is held in memory, whatever the computer has.
const MOST_HELD: u64 = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ntfs,
    Ext4,
}

/// How small a file system can get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Least {
    pub kind: Kind,
    /// Bytes: what is in it, all moved together.
    pub bytes: u64,
}

/// A part of putting what is held in place: all of it is on the disk
/// before the next is begun, and within it any may be before any other.
enum Stage {
    /// Bytes, at a place in the partition.
    Write(Vec<(u64, Vec<u8>)>),
    /// Blocks that are held.
    Put(Vec<u64>),
}

fn write(disk: &File, place: Partition, held: &mut Held, stages: &[Stage]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    for stage in stages {
        match stage {
            Stage::Write(writes) => {
                for (at, bytes) in writes {
                    disk.write_all_at(bytes, place.start * SECTOR + at)?;
                }
                disk.sync_all()?;
            }
            Stage::Put(blocks) => held.put(blocks)?,
        }
    }
    Ok(())
}

pub fn refuse<T>(why: &str) -> io::Result<T> {
    Err(io::Error::other(why))
}

const ENCRYPTED: &str = "The partition is encrypted. Turn encryption off in the system it belongs to, then try again.";
const OTHER_KIND: &str = "This kind of partition can't be made smaller.";
const NOT_CHANGED: &str = "The partition could not be made smaller. Nothing was changed.";

/// The file system in the partition `place` of `disk`, by what it begins
/// with.
fn kind_of(disk: &File, place: Partition) -> io::Result<Kind> {
    use std::os::unix::fs::FileExt;
    let mut start = vec![0u8; 0x10100];
    disk.read_exact_at(&mut start, place.start * SECTOR)?;
    if &start[3..11] == b"NTFS    " {
        return Ok(Kind::Ntfs);
    }
    if &start[3..11] == b"-FVE-FS-" {
        return refuse("Windows' disk is encrypted. In Windows, turn off BitLocker or Device Encryption in Settings, wait until it has finished, then try again.");
    }
    if start.starts_with(b"LUKS\xba\xbe") {
        return refuse(ENCRYPTED);
    }
    if start[1024 + 0x38..1024 + 0x3A] == [0x53, 0xEF] {
        return Ok(Kind::Ext4);
    }
    refuse(OTHER_KIND)
}

/// What the Linux in `place` calls itself ("Ubuntu"), if there is one.
pub fn name_in(disk: &File, place: Partition) -> Option<String> {
    let read_only = serve(disk, place, Free::default(), 0, "name").ok()?;
    ["/etc/os-release", "/usr/lib/os-release"].iter().find_map(|file| {
        let output = tool("debugfs")
            .arg("-R")
            .arg(format!("cat {file}"))
            .arg(read_only.path())
            .output()
            .ok()?;
        name_of(&String::from_utf8_lossy(&output.stdout))
    })
}

/// The name in an `os-release` file: `NAME="Ubuntu"`. It is somebody
/// else's file: a short line of plain text, or none.
fn name_of(text: &str) -> Option<String> {
    let line = text.lines().find_map(|line| line.strip_prefix("NAME="))?;
    let name: String = line
        .trim()
        .trim_matches(['"', '\''])
        .chars()
        .filter(|c| c.is_alphanumeric() || " .+-!".contains(*c))
        .take(40)
        .collect();
    (!name.trim().is_empty()).then(|| name.trim().to_string())
}

/// How small the file system in `place` can get, or a sentence that says
/// why it is left alone.
pub fn least(disk: &File, place: Partition) -> io::Result<Least> {
    let kind = kind_of(disk, place)?;
    if kind == Kind::Ntfs {
        redo::finish(disk, place)?;
    }
    // Only read: nothing is free, and nothing may be held.
    let read_only = serve(disk, place, Free::default(), 0, "ask")?;
    let bytes = match kind {
        Kind::Ntfs => ntfs::least(read_only.path())?,
        Kind::Ext4 => ext4::least(disk, place, read_only.path())?,
    };
    Ok(Least { kind, bytes })
}

/// Make the file system in `place` fit `bytes`. `step` is told how far
/// along it is, in hundredths. On an error the partition is as it was,
/// unless the error says otherwise.
pub fn shrink(disk: &File, place: Partition, bytes: u64, step: &mut dyn FnMut(u32)) -> io::Result<()> {
    let Prepared { kind, mut held, journal } = prepare(disk, place, bytes, step)?;
    match kind {
        Kind::Ntfs => {
            let redo = redo::keep(disk, place, &held, bytes)?;
            let stages = ntfs::stages(disk, place, &held)?;
            write(disk, place, &mut held, &stages)?;
            if let Some(redo) = redo {
                redo.done(disk, place)?;
            }
        }
        Kind::Ext4 => {
            let stages = ext4::stages(disk, place, &held, &journal)?;
            write(disk, place, &mut held, &stages)?;
        }
    }

    // As the disk has it, not as it is remembered.
    forget_cached(disk);
    if !held.is_put()? {
        return refuse("The disk did not keep what was written to it. Check the other system before using this disk.");
    }
    let after = serve(disk, place, Free::default(), 0, "after")?;
    match kind {
        Kind::Ntfs => ntfs::whole(after.path()),
        Kind::Ext4 => ext4::whole(after.path()),
    }
}

struct Prepared {
    kind: Kind,
    held: Held,
    /// Where an ext4 file system's journal is to be.
    journal: Vec<u64>,
}

/// Everything up to where nothing that is in use has been changed: the
/// file system as it will be, checked, and what is to be written for it.
fn prepare(disk: &File, place: Partition, bytes: u64, step: &mut dyn FnMut(u32)) -> io::Result<Prepared> {
    let least = least(disk, place)?;
    if bytes < least.bytes || bytes > place.sectors * SECTOR {
        return refuse("There is less free space than before. Choose the size again.");
    }
    let bytes = bytes / BLOCK * BLOCK;
    let free = {
        let read_only = serve(disk, place, Free::default(), 0, "map")?;
        match least.kind {
            Kind::Ntfs => ntfs::free(disk, place, read_only.path())?,
            Kind::Ext4 => ext4::free(place, read_only.path())?,
        }
    };

    let copy = serve(disk, place, free, memory_to_spare(), "copy")?;
    let done = match least.kind {
        Kind::Ntfs => ntfs::resize(copy.path(), bytes, step),
        Kind::Ext4 => ext4::resize(copy.path(), bytes, step),
    };
    // Asked while it is there to be asked.
    let journal = match least.kind {
        Kind::Ext4 if done.is_ok() => ext4::journal_blocks(copy.path())?,
        _ => Vec::new(),
    };
    let mut held = copy.end()?;
    if let Some(why) = &held.failed {
        return refuse(&format!("{NOT_CHANGED} ({why})"));
    }
    done?;
    held.settle()?;
    Ok(Prepared {
        kind: least.kind,
        held,
        journal,
    })
}

fn serve(disk: &File, place: Partition, free: Free, limit: u64, name: &str) -> io::Result<Served> {
    let held = Held::new(
        disk.try_clone()?,
        place.start * SECTOR,
        place.sectors * SECTOR,
        free,
        limit,
    );
    let at = PathBuf::from(format!("{PLACE}-{}-{name}", std::process::id()));
    Served::new(held, &at)
}

/// Half of what memory is free, for what is held.
fn memory_to_spare() -> u64 {
    let told = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kilobytes: u64 = told
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    (kilobytes * 512).min(MOST_HELD)
}

/// Have the kernel let go of what it remembers of the disk.
fn forget_cached(disk: &File) {
    use std::os::fd::AsRawFd;
    // SAFETY: advice on a file that is open.
    unsafe { libc::posix_fadvise(disk.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
}

/// A tool of the installer's, or of the computer the tests run on.
fn tool(name: &str) -> Command {
    let mut command = match std::env::var_os("SAULE_NTFS_TOOLS") {
        Some(folder) if name.contains("ntfs") => {
            let folder = Path::new(&folder);
            let at = ["usr/sbin", "usr/bin"]
                .iter()
                .map(|part| folder.join(part).join(name))
                .find(|path| path.exists());
            let mut command = Command::new(at.unwrap_or_else(|| name.into()));
            command.env("LD_LIBRARY_PATH", folder.join("usr/lib/x86_64-linux-gnu"));
            command
        }
        _ => {
            let at = ["/sbin", "/usr/sbin", "/bin", "/usr/bin"]
                .iter()
                .map(|folder| Path::new(folder).join(name))
                .find(|path| path.exists());
            Command::new(at.unwrap_or_else(|| name.into()))
        }
    };
    // What they say is read here, so always in one language.
    command.env("LC_ALL", "C").stdin(Stdio::null());
    command
}

fn said(output: &Output) -> String {
    let mut all = String::from_utf8_lossy(&output.stdout).into_owned();
    all.push_str(&String::from_utf8_lossy(&output.stderr));
    all
}

/// Run a tool that says how far along it is, `answer` typed to it. All it
/// said, and whether it went well.
fn run_with_steps(
    mut command: Command,
    answer: &str,
    found: impl Fn(&str) -> Option<u32>,
    step: &mut dyn FnMut(u32),
) -> io::Result<(bool, String)> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(answer.as_bytes());
    }
    let mut errors = child.stderr.take().expect("piped");
    let errors = std::thread::spawn(move || {
        let mut all = Vec::new();
        let _ = errors.read_to_end(&mut all);
        String::from_utf8_lossy(&all).into_owned()
    });
    let mut all = String::new();
    let mut out = BufReader::new(child.stdout.take().expect("piped"));
    let mut piece = Vec::new();
    // Progress is written over itself: by a return, not a new line.
    while out.read_until(b'\r', &mut piece)? > 0 {
        let text = String::from_utf8_lossy(&piece).into_owned();
        if let Some(at) = found(&text) {
            step(at.min(100));
        }
        all.push_str(&text);
        piece.clear();
    }
    let went = child.wait()?.success();
    all.push_str(&errors.join().unwrap_or_default());
    Ok((went, all))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

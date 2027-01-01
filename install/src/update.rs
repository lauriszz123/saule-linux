//! Updating an installed system from a file.
//!
//! An update is one file: the kernel, the initramfs and every graphics
//! driver pack, as the stick carries them, with a signature at its end.
//!
//! ```text
//!   SAULE-UPDATE 1
//!   version 2026.11.25
//!   file vmlinuz 8617472
//!   file initramfs.cpio.gz 44150298
//!   file drivers/intel.cpio.gz 31006213
//!   end
//!   …the files' bytes, one after another, in that order…
//!   …64 bytes: the signature of everything before it…
//! ```
//!
//! Whoever can make the machine take an update can replace its kernel, so
//! an update is only taken when it is signed (Ed25519, over the SHA-512
//! of the file) with the key whose public half is built into this program
//! (`config/update.pub`). The private half is the builder's, and is not
//! in the repository.
//!
//! Applying one writes the new files beside the old in the system's
//! partition, flushes them, and only then renames them over the old: a
//! power cut leaves the old system or the new one, and a kernel and an
//! initramfs of two versions for no longer than the two renames take.
//! Of the driver packs, the one this machine has is replaced. The kernel
//! options the machine starts with are left as they are.
//!
//! **Packages of the system's own** (the web engine, `saule-webkit`, which
//! Ubuntu's archive does not have) travel as `packages/index` and
//! `packages/<name>.deb`: a folder as `pkg fetch` makes one. They are not
//! the system partition's: they are written to the data disk, where
//! saule-system installs from (`var/cache/pkg/incoming`, see
//! `../system/src/tools.rs`), and their index joins any already there.
//!
//! **The apps** are kept on the disk and not in memory
//! (`../init/src/disk.rs`): `disk/<version>/` in the system's partition,
//! beside the initramfs of that version. In an update they are the first
//! part of the file called `initramfs.cpio.gz`, as an archive of their own
//! that is not compressed (`cpio.rs`), with the initramfs after it:
//!
//! ```text
//!   bin/apps/<name>…, bin/<name>…        the archive, to a whole 512 bytes
//!   the initramfs, compressed            the rest
//! ```
//!
//! Applying one unpacks the archive into `disk/<version>/` and keeps the
//! rest as the initramfs. The folder is whole on the disk before the
//! initramfs is replaced, and the one for the version running is left
//! until a later update, so each initramfs finds its own apps whenever
//! the power goes. The file is laid out so because an installed system
//! is updated by the updater it has: one from before the apps were kept
//! on the disk knows the four names above and no others, writes that
//! file whole, and the kernel unpacks both parts into memory, where that
//! system's apps always were. It keeps them on the disk from its next
//! update on.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use sha2::{Digest, Sha512};

use crate::checked::{Sums, PIECE};
use crate::cpio;
use crate::disks;
use crate::layout::{self, SYSTEM_LABEL};
use crate::sys::Mounted;

pub(crate) const MAGIC: &str = "SAULE-UPDATE 1";
const SIGNATURE: u64 = 64;
pub(crate) const TARGET_AT: &str = "/run/saule/update";
/// Where init keeps the system partition mounted, read only.
pub(crate) const MOUNTED: &str = "/run/saule/disk";
/// The file the apps travel in front of, and where they are kept.
const INITRAMFS: &str = "initramfs.cpio.gz";
const DISK: &str = "disk";
/// What the running system says its version is.
const RELEASE: &str = "/etc/saule-release";
/// Where an update's packages go: the folder saule-system installs from.
const INCOMING: &str = "/data/system/var/cache/pkg/incoming";
const PACKAGES: &str = "packages/";

/// The public half of the key updates are signed with, in hexadecimal.
pub(crate) const PUBLIC: &str = include_str!("../../config/update.pub");

/// What an update says of itself before its files.
#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    pub version: String,
    /// Each file's name and length, in the order their bytes follow.
    pub files: Vec<(String, u64)>,
    /// Where the first file's bytes start.
    pub(crate) body_at: u64,
    /// What the file was as it was checked: it is read by these alone from
    /// then on (`checked.rs`).
    pub(crate) sums: Sums,
}

fn refuse<T>(why: impl Into<String>) -> io::Result<T> {
    Err(io::Error::other(why.into()))
}

/// Whether `name` is one of the files an update may carry: nothing that
/// could be written anywhere but where the system's files go.
fn allowed(name: &str) -> bool {
    if matches!(name, "vmlinuz" | "initramfs.cpio.gz" | "drivers.list" | "packages/index") {
        return true;
    }
    if let Some(graphics) = name.strip_prefix(crate::graphics::PREFIX) {
        return crate::graphics::named(graphics);
    }
    if let Some(deb) = name.strip_prefix(PACKAGES) {
        return deb.ends_with(".deb")
            && !deb.starts_with('.')
            && deb
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '_' | '~'));
    }
    name.strip_prefix("drivers/")
        .and_then(|pack| pack.strip_suffix(".cpio.gz"))
        .is_some_and(|pack| {
            !pack.is_empty()
                && pack
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

fn read_header(file: &mut File, sums: Sums) -> io::Result<Header> {
    let mut reader = BufReader::new(sums.over(file));
    let mut at = 0u64;
    let mut line = String::new();
    let mut next = |line: &mut String, at: &mut u64| -> io::Result<String> {
        line.clear();
        let read = reader.by_ref().take(512).read_line(line)?;
        if read == 0 || !line.ends_with('\n') {
            return refuse("This is not an update for Saule Linux.");
        }
        *at += read as u64;
        Ok(line.trim_end().to_string())
    };

    if next(&mut line, &mut at)? != MAGIC {
        return refuse("This is not an update for Saule Linux.");
    }
    let mut version = String::new();
    let mut files = Vec::new();
    loop {
        let said = next(&mut line, &mut at)?;
        if said == "end" {
            break;
        }
        let mut words = said.split(' ');
        match (words.next(), words.next(), words.next()) {
            (Some("version"), Some(v), None) => version = v.to_string(),
            (Some("file"), Some(name), Some(length)) if allowed(name) => {
                let length = length
                    .parse::<u64>()
                    .or_else(|_| refuse("The update file is damaged."))?;
                files.push((name.to_string(), length));
            }
            _ => return refuse("The update file is damaged."),
        }
        if files.len() > 64 {
            return refuse("The update file is damaged.");
        }
    }
    Ok(Header {
        version,
        files,
        body_at: at,
        sums,
    })
}

/// The SHA-512 of all of `file` but the signature at its end, the
/// signature, and the sums of the file's pieces as they were then.
fn digest_and_signature(file: &mut File) -> io::Result<(Sha512, [u8; 64], Sums)> {
    let length = file.metadata()?.len();
    if length < SIGNATURE {
        return refuse("The update file is damaged.");
    }
    file.seek(SeekFrom::Start(0))?;
    let mut hash = Sha512::new();
    let mut left = length - SIGNATURE;
    let mut sums = Sums::default();
    let mut buffer = vec![0u8; PIECE];
    while left > 0 {
        let want = left.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..want])?;
        hash.update(&buffer[..want]);
        sums.add(&buffer[..want]);
        left -= want as u64;
    }
    let mut signature = [0u8; 64];
    file.read_exact(&mut signature)?;
    Ok((hash, signature, sums))
}

pub(crate) fn key_from_hex(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Read `file`'s header, having made sure the whole file is as its maker
/// signed it. `public` is the key to check against, in hexadecimal.
pub fn check(file: &mut File, public: &str) -> io::Result<Header> {
    let Some(key) = key_from_hex(public).and_then(|key| VerifyingKey::from_bytes(&key).ok()) else {
        return refuse("This system has no key to check updates with.");
    };
    let (hash, signature, sums) = digest_and_signature(file)?;
    let signature = Signature::from_bytes(&signature);
    if key.verify_prehashed(hash, None, &signature).is_err() {
        return refuse("The update is not signed by this system's maker, and was not installed.");
    }
    let length = sums.length() + SIGNATURE;
    let header = read_header(file, sums)?;
    let files: u64 = header.files.iter().map(|(_, length)| length).sum();
    if header.body_at + files + SIGNATURE != length {
        return refuse("The update file is damaged.");
    }
    Ok(header)
}

/// Make the update file `out` from the folder `root`, laid out as the
/// stick is, signed with the private key in `key_file`.
pub fn bundle(
    out: &Path,
    root: &Path,
    key_file: &Path,
    version: &str,
    packages: Option<&Path>,
) -> io::Result<()> {
    let private = fs::read_to_string(key_file)?;
    let Some(private) = key_from_hex(&private) else {
        return refuse(format!("{} is not a signing key", key_file.display()));
    };
    let key = SigningKey::from_bytes(&private);

    let mut names = vec!["vmlinuz".to_string(), "initramfs.cpio.gz".to_string()];
    if root.join("drivers.list").is_file() {
        names.push("drivers.list".to_string());
    }
    let mut packs: Vec<String> = fs::read_dir(root.join("drivers"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| format!("drivers/{}", entry.file_name().to_string_lossy()))
        .filter(|name| allowed(name))
        .collect();
    packs.sort();
    names.extend(packs);

    // The packages of the system's own, from their folder: its debs, then
    // its index (written last, so a folder cut short has none).
    if let Some(folder) = packages {
        let mut debs: Vec<String> = fs::read_dir(folder)?
            .flatten()
            .map(|entry| format!("{PACKAGES}{}", entry.file_name().to_string_lossy()))
            .filter(|name| name.ends_with(".deb") && allowed(name))
            .collect();
        debs.sort();
        names.extend(debs);
        names.push(format!("{PACKAGES}index"));
    }
    let source = |name: &str| -> PathBuf {
        match (name.strip_prefix(PACKAGES), packages) {
            (Some(file), Some(folder)) => folder.join(file),
            _ => root.join(name),
        }
    };

    // The apps a stick keeps beside its initramfs, in front of it.
    let apps = match root.join(DISK).is_dir() {
        true if !root.join(DISK).join(version).is_dir() => {
            return refuse(format!(
                "{} has apps, but none for version {version}",
                root.display()
            ));
        }
        // The graphics files travel apart (`graphics.rs`).
        true => cpio::pack_except(&root.join(DISK).join(version), &[Path::new("graphics")])?,
        false => Vec::new(),
    };

    let mut head = format!("{MAGIC}\nversion {version}\n");
    for name in &names {
        let mut length = fs::metadata(source(name))?.len();
        if name == INITRAMFS {
            length += apps.len() as u64;
        }
        head.push_str(&format!("file {name} {length}\n"));
    }
    head.push_str("end\n");

    let part = out.with_extension("part");
    let mut file = File::create(&part)?;
    let mut hash = Sha512::new();
    file.write_all(head.as_bytes())?;
    hash.update(head.as_bytes());
    let mut buffer = vec![0u8; 1 << 20];
    for name in &names {
        if name == INITRAMFS {
            file.write_all(&apps)?;
            hash.update(&apps);
        }
        let mut from = File::open(source(name))?;
        loop {
            let read = from.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            file.write_all(&buffer[..read])?;
            hash.update(&buffer[..read]);
        }
    }
    let signature = key
        .sign_prehashed(hash, None)
        .or_else(|_| refuse("could not sign the update"))?;
    file.write_all(&signature.to_bytes())?;
    file.sync_all()?;
    fs::rename(&part, out)
}

/// Make a new key: the private half into `private`, for the builder to
/// keep, and the public half into `public`, for the system to check by.
pub fn keygen(private: &Path, public: &Path) -> io::Result<()> {
    if private.exists() {
        return refuse(format!(
            "{} is there already: updates signed with another key would not be taken",
            private.display()
        ));
    }
    let mut seed = [0u8; 32];
    File::open("/dev/urandom")?.read_exact(&mut seed)?;
    let key = SigningKey::from_bytes(&seed);
    if let Some(folder) = private.parent() {
        fs::create_dir_all(folder)?;
    }
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(private)?;
        writeln!(file, "{}", hex(&seed))?;
    }
    fs::write(public, format!("{}\n", hex(key.verifying_key().as_bytes())))
}

/// What an update file says it is, without applying it: checked first.
pub fn version_of(path: &Path) -> io::Result<String> {
    Ok(check(&mut File::open(path)?, PUBLIC)?.version)
}

/// Apply the update in `path` to this machine's system partition.
pub fn apply(path: &Path) -> io::Result<()> {
    println!("step verify");
    let mut file = File::open(path)?;
    let header = check(&mut file, PUBLIC)?;
    let running = running_version();
    if older(&header.version, &running) {
        return refuse(format!(
            "Version {} is older than the version installed ({running}).",
            header.version
        ));
    }

    let Some(device) = system_device() else {
        return refuse("This computer has no installed Saule Linux to update.");
    };

    println!("step write");
    // Init keeps this partition mounted, read only, for the apps on it.
    let target = Mounted::writable(&device, Path::new(TARGET_AT))?;
    let pack = pack_for_update(&mut file, &header)?;
    let mut write = || {
        write_into(
            &mut file,
            &header,
            target.path(),
            &running,
            Path::new(INCOMING),
            pack.as_deref(),
        )
    };
    let mut written = write();
    // Full: an update is worth more than the way back from the one before.
    let previous = target.path().join(PREVIOUS);
    if written.as_ref().is_err_and(full) && previous.is_dir() {
        fs::remove_dir_all(&previous)?;
        written = write();
    }
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    target.unmount()?;
    written.map_err(said)?;
    // The graphics files of versions neither running nor about to.
    crate::graphics::tidy(
        Path::new(crate::graphics::STORE),
        &[&header.version, &running],
    );
    println!("done {}", header.version);
    Ok(())
}

/// The update in `path`, checked and put on the system partition of a
/// system just installed (`newest.rs`), mounted at `target`, which has
/// `there`; its packages into `incoming`. The version it is.
pub(crate) fn apply_to(path: &Path, target: &Path, there: &str, incoming: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let header = check(&mut file, PUBLIC)?;
    if older(&header.version, there) {
        return refuse("The update is older than the version installed.");
    }
    let pack = pack_for_update(&mut file, &header)?;
    write_into(&mut file, &header, target, there, incoming, pack.as_deref()).map_err(said)?;
    Ok(header.version)
}

/// The version of the system running, as its release file says.
pub(crate) fn running_version() -> String {
    let release = fs::read_to_string(RELEASE).unwrap_or_default();
    release.lines().next().unwrap_or("").trim().to_string()
}

/// Whether `error` is the disk having no room left.
pub(crate) fn full(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::StorageFull
}

/// `error` as it is said: the partition having no room left in words.
pub(crate) fn said(error: io::Error) -> io::Error {
    if full(&error) {
        io::Error::new(
            io::ErrorKind::StorageFull,
            "There isn't enough space on the system disk.",
        )
    } else {
        error
    }
}

/// Room on the system partition, `target`, before anything is written to
/// it. The apps of two versions are needed there and no more: the one
/// running, and the one the partition starts next (`version`), each with
/// the graphics files of its own. An older version's, and whatever a
/// write cut short left behind (`….new`), are of no use to either. They
/// were left until an update was whole: an older version with NVIDIA's
/// driver (184 MB) beside the running one with its own filled the 512 MiB
/// partition, and no update could be written to it after (#120).
///
/// A version folder is only let go of when both versions are known: the
/// running one, from its release file, and the next, from the partition.
pub(crate) fn make_room(target: &Path, running: &str) {
    for path in leftovers(target, running) {
        let _ = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
}

/// What `make_room` takes away from `target`, which may be read only.
pub(crate) fn leftovers(target: &Path, running: &str) -> Vec<PathBuf> {
    let next = fs::read_to_string(target.join("version")).unwrap_or_default();
    let next = next.trim();
    let known = !running.is_empty() && !next.is_empty();
    let half_written = |entry: &fs::DirEntry| entry.file_name().to_string_lossy().ends_with(".new");
    let mut out = Vec::new();
    for entry in fs::read_dir(target.join(DISK))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if half_written(&entry) || (known && name != running && name != next) {
            out.push(entry.path());
            continue;
        }
        let graphics = entry.path().join("graphics");
        for each in fs::read_dir(graphics).into_iter().flatten().flatten() {
            if half_written(&each) {
                out.push(each.path());
            }
        }
    }
    // The new version runs: the one before it is not gone back to.
    if known && running == next && target.join(PREVIOUS).is_dir() {
        out.push(target.join(PREVIOUS));
    }
    for folder in [target.to_path_buf(), target.join("drivers")] {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if half_written(&entry) {
                out.push(entry.path());
            }
        }
    }
    out
}

/// At each start (saule-system runs it): what a write cut short left on
/// the system partition, and the versions neither running nor next, taken
/// away; and the downloaded graphics files of other versions. Before, they
/// were only taken away as an update was written, by the installer of the
/// system running: one from before that never did, and each update it
/// failed to write left more behind it, until none could be (#120). The
/// partition, mounted read only (`MOUNTED`), is made writable only where
/// there is something to take away.
pub fn tidy() -> io::Result<()> {
    let running = running_version();
    let mounted = Path::new(MOUNTED);
    if running.is_empty() || !mounted.join("version").is_file() {
        return Ok(());
    }
    let next = fs::read_to_string(mounted.join("version")).unwrap_or_default();
    crate::graphics::tidy(Path::new(crate::graphics::STORE), &[&running, next.trim()]);
    let gone = leftovers(mounted, &running);
    if gone.is_empty() {
        return Ok(());
    }
    // The version before this one, until this one has shown a screen.
    if mounted.join(PREVIOUS).is_dir() && !shown() {
        return Ok(());
    }
    let Some(device) = system_device() else {
        return Ok(());
    };
    let target = Mounted::writable(&device, Path::new(TARGET_AT))?;
    make_room(target.path(), &running);
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    target.unmount()?;
    for path in gone {
        println!("removed {}", path.strip_prefix(mounted).unwrap_or(&path).display());
    }
    Ok(())
}

/// Whether the desktop has come up, waited for for a while: init has a
/// file made as the first screen is drawn (`../init/src/start_screen.rs`),
/// where it shows a start screen until then.
pub(crate) fn shown() -> bool {
    let folder = Path::new("/run/saule/start");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(300);
    while folder.is_dir() && !folder.join("up").exists() {
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    true
}

/// The installed system's partition.
pub(crate) fn system_device() -> Option<PathBuf> {
    disks::all().into_iter().find_map(|disk| {
        let (number, _) = disks::labelled_partition(&disk, SYSTEM_LABEL)?;
        Some(Path::new("/dev").join(layout::partition_name(&disk.name, number)))
    })
}

/// Whether `version` comes before `than`: both numbers between dots
/// (2026.12.08.1310), compared number by number, a missing one as 0. An
/// update older than the system running is not taken: it would put back
/// what the newer one fixed. One that is not such a number either way
/// cannot be told, and is not held back. The same version again is taken,
/// to mend a system whose files were damaged.
pub fn older(version: &str, than: &str) -> bool {
    let numbers = |text: &str| -> Option<Vec<u64>> {
        if text.is_empty() {
            return None;
        }
        text.split('.').map(|part| part.parse::<u64>().ok()).collect()
    };
    let (Some(mut version), Some(mut than)) = (numbers(version), numbers(than)) else {
        return false;
    };
    let length = version.len().max(than.len());
    version.resize(length, 0);
    than.resize(length, 0);
    version < than
}

/// Put the update's files in `target`, the system partition's folder:
/// each written beside its old self and flushed, then all of them
/// renamed into place. The apps in front of the initramfs go into the
/// folder for the update's version, which is in place before the
/// initramfs is. `running` is the version of the system doing this,
/// whose apps are left where they are.
fn write_into(
    file: &mut File,
    header: &Header,
    target: &Path,
    running: &str,
    incoming: &Path,
    pack: Option<&str>,
) -> io::Result<()> {
    // The driver pack this machine's chips take (`pack`), where the update
    // says which; else the packs it has: those are replaced, no others
    // are added.
    let has_pack = |name: &str| match pack {
        Some(pack) => name == format!("drivers/{pack}.cpio.gz"),
        None => target.join(name).is_file(),
    };
    // A version is a folder's name here: an update that calls itself
    // anything else brings no apps.
    let named = !header.version.is_empty()
        && header
            .version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && !header.version.starts_with('.');
    let apps = target.join(DISK).join(&header.version);
    let apps_part = target.join(DISK).join(format!("{}.new", header.version));
    let mut brought_apps = false;
    make_room(target, running);

    let mut made: Vec<(PathBuf, PathBuf)> = Vec::new();
    // As it was checked, or not at all.
    let mut file = header.sums.over(file);
    let mut at = header.body_at;
    let mut buffer = vec![0u8; 1 << 20];
    // Each file beside its old self. One cut short (the disk full, the
    // update file short) takes all of them with it: none of them is used
    // until all are renamed, and the room is the next try's.
    let mut write_all = || -> io::Result<()> {
        for (name, length) in &header.files {
            let wanted = !name.starts_with("drivers/") || has_pack(name);
            if wanted {
                let place = match name.strip_prefix(PACKAGES) {
                    Some(file) => incoming.join(file),
                    None => target.join(name),
                };
                let part = place.with_file_name(format!(
                    "{}.new",
                    place.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                ));
                if let Some(folder) = part.parent() {
                    fs::create_dir_all(folder)?;
                }
                made.push((part.clone(), place));
                file.seek(SeekFrom::Start(at))?;
                let mut left = *length;

                // The apps, off the front of the initramfs.
                if name == INITRAMFS && named {
                    let mut start = [0u8; 6];
                    let peeked = file.read(&mut start)?;
                    file.seek(SeekFrom::Start(at))?;
                    if cpio::begins(&start[..peeked]) {
                        let _ = fs::remove_dir_all(&apps_part);
                        let mut reader = BufReader::new(&mut file);
                        let read = cpio::unpack(&mut reader, left, &apps_part).or_else(|error| {
                            if full(&error) {
                                Err(error)
                            } else {
                                refuse("The update file is damaged.")
                            }
                        })?;
                        drop(reader);
                        file.seek(SeekFrom::Start(at + read))?;
                        left -= read;
                        brought_apps = true;
                    }
                }

                let mut out = File::create(&part)?;
                while left > 0 {
                    let want = left.min(buffer.len() as u64) as usize;
                    file.read_exact(&mut buffer[..want])?;
                    out.write_all(&buffer[..want])?;
                    left -= want as u64;
                }
                out.sync_all()?;
            }
            at += length;
        }
        Ok(())
    };
    if let Err(error) = write_all() {
        for (part, _) in &made {
            let _ = fs::remove_file(part);
        }
        let _ = fs::remove_dir_all(&apps_part);
        return Err(error);
    }

    // The apps first: an initramfs is never there before its own are. The
    // running system's are the ones it has open, and an update to the
    // version it already is brings the same.
    if brought_apps {
        if header.version == running && apps.is_dir() {
            fs::remove_dir_all(&apps_part)?;
        } else {
            let _ = fs::remove_dir_all(&apps);
            fs::rename(&apps_part, &apps)?;
        }
        File::open(target.join(DISK))?.sync_all()?;
    }
    keep_previous(target, running);
    for (part, place) in &made {
        if place == &incoming.join("index") {
            join_index(part, place)?;
            continue;
        }
        fs::rename(part, place)?;
    }
    if let Some(pack) = pack {
        switch_pack(target, pack)?;
    }
    fs::write(target.join("version"), format!("{}\n", header.version))?;
    File::open(target)?.sync_all()?;

    // Apps of versions that are neither running nor about to: an update
    // before the last one's.
    if brought_apps {
        for folder in fs::read_dir(target.join(DISK))?.flatten() {
            let name = folder.file_name();
            if name != header.version.as_str() && name != running {
                let _ = fs::remove_dir_all(folder.path());
            }
        }
    }
    Ok(())
}

/// Where the kernel and the initramfs an update replaced are, until the new
/// version has started.
pub(crate) const PREVIOUS: &str = "previous";
/// What is kept there: what a version is started from. Its apps stay in
/// its own folder of `disk`.
pub(crate) const STARTED_FROM: [&str; 2] = ["vmlinuz", INITRAMFS];

/// Keep what the running version started from, for a new version that
/// doesn't start (`repair.rs`): under a second name, which takes no room
/// until the first is given to the new one's. Where the files there are
/// not the running version's (an update after an update, with no start in
/// between), what is kept stays.
fn keep_previous(target: &Path, running: &str) {
    // None said: installed before that was, and not updated since.
    let there = fs::read_to_string(target.join("version")).unwrap_or_else(|_| running.to_string());
    if running.is_empty() || there.trim() != running {
        return;
    }
    let folder = target.join(PREVIOUS);
    let _ = fs::remove_dir_all(&folder);
    let kept = fs::create_dir_all(&folder).and_then(|()| {
        for name in STARTED_FROM {
            fs::hard_link(target.join(name), folder.join(name))?;
        }
        // Last: without it the folder says nothing.
        fs::write(folder.join("version"), format!("{running}\n"))
    });
    if kept.is_err() {
        let _ = fs::remove_dir_all(&folder);
    }
}

/// Start the machine with `pack`, if it started with another: GRUB's
/// configuration told, and the other packs let go of. A laptop whose
/// NVIDIA chip had no pack took Intel's, and takes NVIDIA's (which has
/// Intel's drivers too) once an update brings it.
fn switch_pack(target: &Path, pack: &str) -> io::Result<()> {
    let wanted = format!("/drivers/{pack}.cpio.gz");
    if !target.join(&wanted[1..]).is_file() {
        return Ok(());
    }
    let config = target.join("grub/grub.cfg");
    let Ok(text) = fs::read_to_string(&config) else {
        return Ok(());
    };
    let changed: Vec<String> = text
        .lines()
        .map(|line| {
            let Some(files) = line.trim_start().strip_prefix("initrd ") else {
                return line.to_string();
            };
            let indent = &line[..line.len() - line.trim_start().len()];
            let mut files: Vec<&str> = files
                .split_whitespace()
                .filter(|file| !(file.starts_with("/drivers/") && file.ends_with(".cpio.gz")))
                .collect();
            files.push(&wanted);
            format!("{indent}initrd {}", files.join(" "))
        })
        .collect();
    let mut changed = changed.join("\n");
    if text.ends_with('\n') {
        changed.push('\n');
    }
    if changed != text {
        let part = config.with_extension("cfg.new");
        fs::write(&part, &changed)?;
        File::open(&part)?.sync_all()?;
        fs::rename(&part, &config)?;
    }
    for old in fs::read_dir(target.join("drivers")).into_iter().flatten().flatten() {
        let name = old.file_name().to_string_lossy().into_owned();
        if name.ends_with(".cpio.gz") && format!("/drivers/{name}") != wanted {
            let _ = fs::remove_file(old.path());
        }
    }
    Ok(())
}

/// The pack this machine's chips take, of those the update in `file`
/// carries, by its `drivers.list`; `None` where it says none.
fn pack_for_update(file: &mut File, header: &Header) -> io::Result<Option<String>> {
    let mut file = header.sums.over(file);
    let mut at = header.body_at;
    let mut list = None;
    for (name, length) in &header.files {
        if name == "drivers.list" && *length < 1 << 20 {
            file.seek(SeekFrom::Start(at))?;
            let mut text = String::new();
            Read::take(&mut file, *length).read_to_string(&mut text)?;
            list = Some(text);
        }
        at += length;
    }
    let Some(list) = list else {
        return Ok(None);
    };
    let carried = |pack: &str| {
        let name = format!("drivers/{pack}.cpio.gz");
        header.files.iter().any(|(file, _)| *file == name)
    };
    Ok(crate::drivers::pack_for(&list, &crate::drivers::chips(), carried))
}

/// An update's package index, `part`, made the folder's `index`: added
/// to one already there (packages a stick left, not yet installed), each
/// package's line the update's where both have one.
fn join_index(part: &Path, index: &Path) -> io::Result<()> {
    let new = fs::read_to_string(part)?;
    let named = |line: &str| line.split('\t').next().unwrap_or("").to_string();
    let brought: Vec<String> = new.lines().filter(|l| !l.is_empty()).map(named).collect();
    let mut lines: Vec<String> = fs::read_to_string(index)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty() && !brought.contains(&named(line)))
        .map(String::from)
        .collect();
    lines.extend(new.lines().filter(|l| !l.is_empty()).map(String::from));
    let mut text = lines.join("\n");
    text.push('\n');
    fs::write(part, text)?;
    File::open(part)?.sync_all()?;
    fs::rename(part, index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("saule-update-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// A stick's folder, a key, and an update made of the one with the
    /// other. Returns the update's path and the public key.
    fn made(work: &Path, version: &str) -> (PathBuf, String) {
        let root = work.join("root");
        fs::create_dir_all(root.join("drivers")).unwrap();
        fs::write(root.join("vmlinuz"), b"new kernel").unwrap();
        fs::write(root.join("initramfs.cpio.gz"), vec![7u8; 3_000_000]).unwrap();
        fs::write(root.join("drivers.list"), b"8086:* intel\n").unwrap();
        fs::write(root.join("drivers/intel.cpio.gz"), b"new intel").unwrap();
        fs::write(root.join("drivers/gen3.cpio.gz"), b"new gen3").unwrap();
        fs::write(root.join("cmdline"), b"quiet\n").unwrap();
        fs::write(root.join("installer.cpio.gz"), b"not part of an update").unwrap();
        fs::write(root.join("saule-report.key"), REPORT_KEY).unwrap();

        let (private, public) = (work.join("update.key"), work.join("update.pub"));
        if !private.exists() {
            keygen(&private, &public).unwrap();
        }
        let out = work.join("saule.update");
        bundle(&out, &root, &private, version, None).unwrap();
        (out, fs::read_to_string(public).unwrap())
    }

    /// An app may write in the folder an update was downloaded to: what it
    /// changes once the signature was found right must not be installed.
    #[test]
    fn an_update_changed_after_it_was_checked_is_not_installed() {
        let work = folder("swapped");
        let (update, public) = made(&work, "2026.12.16");
        let target = work.join("target");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("vmlinuz"), b"old kernel").unwrap();
        let mut file = File::open(&update).unwrap();
        let header = check(&mut file, &public).unwrap();
        // The same file, written to by an app that has it in its home.
        let mut bytes = fs::read(&update).unwrap();
        let at = bytes.windows(10).position(|w| w == b"new kernel").unwrap();
        bytes[at..at + 10].copy_from_slice(b"bad kernel");
        fs::write(&update, &bytes).unwrap();
        let written =
            write_into(&mut file, &header, &target, "2026.12.15", &target.join("incoming"), None);
        assert!(written.is_err());
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap(), b"old kernel");
        assert!(!target.join("vmlinuz.new").exists());
    }

    /// A laptop that started on Intel's pack, its NVIDIA chip with none,
    /// given NVIDIA's (which has Intel's too) once an update brings it:
    /// GRUB told, every entry, the options kept, the old pack gone.
    #[test]
    fn an_update_moves_a_machine_to_the_pack_its_chips_take() {
        let work = folder("switch");
        let (update, public) = made(&work, "2026.12.16");
        let target = work.join("target");
        fs::create_dir_all(target.join("drivers")).unwrap();
        fs::create_dir_all(target.join("grub")).unwrap();
        fs::write(target.join("drivers/intel.cpio.gz"), b"old intel").unwrap();
        let config = crate::grub::config("quiet", &["/drivers/intel.cpio.gz".into()]);
        fs::write(target.join("grub/grub.cfg"), &config).unwrap();

        let mut file = File::open(&update).unwrap();
        let header = check(&mut file, &public).unwrap();
        // gen3 stands in for NVIDIA's: the pack the chips take.
        write_into(&mut file, &header, &target, "2026.12.15", &target.join("incoming"), Some("gen3"))
            .unwrap();
        assert_eq!(fs::read(target.join("drivers/gen3.cpio.gz")).unwrap(), b"new gen3");
        assert!(!target.join("drivers/intel.cpio.gz").exists());
        let now = fs::read_to_string(target.join("grub/grub.cfg")).unwrap();
        assert_eq!(now, crate::grub::config("quiet", &["/drivers/gen3.cpio.gz".into()]));
        assert_eq!(now.matches("initrd /initramfs.cpio.gz /drivers/gen3.cpio.gz\n").count(), 3);
    }

    /// An older version's apps and what a write cut short left are let go
    /// of before an update is written; the running version's and the next
    /// one's are kept (#120).
    #[test]
    fn room_is_made_on_the_system_partition_first() {
        let work = folder("room");
        let target = work.join("target");
        for version in ["2026.12.15.2306", "2026.12.15.2328", "2026.12.16.1127"] {
            fs::create_dir_all(target.join(DISK).join(version).join("graphics/nvidia-580"))
                .unwrap();
        }
        fs::create_dir_all(target.join("disk/2026.12.16.1127/graphics/nvidia-580.new/lib"))
            .unwrap();
        fs::create_dir_all(target.join("disk/2026.12.17.0900.new/bin")).unwrap();
        fs::create_dir_all(target.join("drivers")).unwrap();
        fs::write(target.join("initramfs.cpio.gz.new"), b"half").unwrap();
        fs::write(target.join("drivers/nvidia.cpio.gz.new"), b"half").unwrap();
        fs::write(target.join("drivers/nvidia.cpio.gz"), b"whole").unwrap();

        // Which version starts next unknown: only what was cut short goes.
        // Listed first, as it is at a start, nothing taken away.
        assert_eq!(leftovers(&target, "2026.12.15.2328").len(), 4);
        assert!(target.join("initramfs.cpio.gz.new").exists());
        make_room(&target, "2026.12.15.2328");
        assert!(target.join("disk/2026.12.15.2306").is_dir());
        assert!(!target.join("disk/2026.12.17.0900.new").exists());
        assert!(!target
            .join("disk/2026.12.16.1127/graphics/nvidia-580.new")
            .exists());
        assert!(!target.join("initramfs.cpio.gz.new").exists());
        assert!(!target.join("drivers/nvidia.cpio.gz.new").exists());
        assert!(target.join("drivers/nvidia.cpio.gz").is_file());

        // Running 2328, starting 1127 next: 2306 is neither.
        fs::write(target.join("version"), "2026.12.16.1127\n").unwrap();
        make_room(&target, "2026.12.15.2328");
        assert!(!target.join("disk/2026.12.15.2306").exists());
        assert!(target
            .join("disk/2026.12.15.2328/graphics/nvidia-580")
            .is_dir());
        assert!(target
            .join("disk/2026.12.16.1127/graphics/nvidia-580")
            .is_dir());

        // The running version unknown: no version's folder goes.
        assert!(leftovers(&target, "").is_empty());
        make_room(&target, "");
        assert!(target.join("disk/2026.12.15.2328").is_dir());
        let _ = fs::remove_dir_all(&work);
    }

    /// An update cut short leaves none of its files behind, and the old
    /// system as it was (#120).
    #[test]
    fn an_update_cut_short_leaves_nothing_of_itself() {
        let work = folder("cut-short");
        let (update, public) = made(&work, "2026.12.16");
        let target = work.join("target");
        fs::create_dir_all(target.join("drivers")).unwrap();
        fs::write(target.join("vmlinuz"), b"old kernel").unwrap();
        fs::write(target.join("drivers/intel.cpio.gz"), b"old intel").unwrap();

        let header = check(&mut File::open(&update).unwrap(), &public).unwrap();
        // The file ends partway into the initramfs.
        let bytes = fs::read(&update).unwrap();
        let short = work.join("short.update");
        fs::write(&short, &bytes[..header.body_at as usize + 1_000_000]).unwrap();
        let mut file = File::open(&short).unwrap();
        let written = write_into(
            &mut file,
            &header,
            &target,
            "2026.12.15",
            &work.join("incoming"),
            None,
        );
        assert!(written.is_err());

        let mut left = Vec::new();
        let mut folders = vec![target.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                }
                if entry.file_name().to_string_lossy().ends_with(".new") {
                    left.push(entry.path());
                }
            }
        }
        assert!(left.is_empty(), "left behind: {left:?}");
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap(), b"old kernel");
        assert_eq!(
            fs::read(target.join("drivers/intel.cpio.gz")).unwrap(),
            b"old intel"
        );
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn a_full_disk_is_said_as_such() {
        let error = said(io::Error::from_raw_os_error(libc::ENOSPC));
        assert_eq!(
            error.to_string(),
            "There isn't enough space on the system disk."
        );
        let other = said(io::Error::other("The update file is damaged."));
        assert_eq!(other.to_string(), "The update file is damaged.");
    }

    /// The report key a stick carries (`make usb-image`), as a marker.
    const REPORT_KEY: &[u8] = b"-----BEGIN OPENSSH PRIVATE KEY-----\nthe stick's alone\n";

    #[test]
    fn the_report_key_on_a_stick_is_never_in_an_update() {
        let work = folder("report-key");
        let (out, public) = made(&work, "2026.12.15");
        let bytes = fs::read(&out).unwrap();
        let found = bytes.windows(REPORT_KEY.len()).any(|w| w == REPORT_KEY);
        assert!(!found, "the update carries the stick's report key");
        let mut file = File::open(&out).unwrap();
        let header = check(&mut file, &public).unwrap();
        assert!(header.files.iter().all(|(name, _)| !name.contains("report")));
        let _ = fs::remove_dir_all(&work);
    }

    #[test]
    fn an_update_s_packages_go_to_the_data_disk_and_join_its_index() {
        let work = folder("packages");
        let root = work.join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("vmlinuz"), b"new kernel").unwrap();
        fs::write(root.join("initramfs.cpio.gz"), b"new initramfs").unwrap();
        let packages = work.join("webkit");
        fs::create_dir_all(&packages).unwrap();
        fs::write(packages.join("saule-webkit_2.54.4-saule1_amd64.deb"), b"the engine").unwrap();
        fs::write(packages.join("index"), b"saule-webkit\t2.54.4-saule1\tnew\n").unwrap();
        let (private, public) = (work.join("update.key"), work.join("update.pub"));
        keygen(&private, &public).unwrap();
        let out = work.join("saule.update");
        bundle(&out, &root, &private, "2026.12.09", Some(&packages)).unwrap();
        let public = fs::read_to_string(public).unwrap();

        // A stick's packages not yet installed, one of them an older engine.
        let target = work.join("target");
        let incoming = work.join("incoming");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&incoming).unwrap();
        fs::write(incoming.join("index"), b"saule-webkit\t2.54.3-saule1\told\nfoot\t1.0\tx\n").unwrap();

        let mut file = File::open(&out).unwrap();
        let header = check(&mut file, &public).unwrap();
        write_into(&mut file, &header, &target, "2026.12.08", &incoming, None).unwrap();

        assert_eq!(fs::read(incoming.join("saule-webkit_2.54.4-saule1_amd64.deb")).unwrap(), b"the engine");
        assert_eq!(
            fs::read_to_string(incoming.join("index")).unwrap(),
            "foot\t1.0\tx\nsaule-webkit\t2.54.4-saule1\tnew\n"
        );
        assert!(!target.join("packages").exists());
        assert_eq!(fs::read(target.join("vmlinuz")).unwrap(), b"new kernel");
    }

    #[test]
    fn only_debs_and_their_index_are_packages() {
        assert!(allowed("packages/index"));
        assert!(allowed("packages/saule-webkit_2.54.4-saule1_amd64.deb"));
        assert!(!allowed("packages/../../etc/passwd.deb"));
        assert!(!allowed("packages/.deb"));
        assert!(!allowed("packages/run.sh"));
        assert!(!allowed("packages/a/b.deb"));
    }

    #[test]
    fn an_update_replaces_the_system_and_this_machine_s_driver_pack() {
        let work = folder("apply");
        let (update, public) = made(&work, "2026.11.25");

        // The system as installed: an old kernel, and the one pack.
        let target = work.join("target");
        fs::create_dir_all(target.join("drivers")).unwrap();
        fs::create_dir_all(target.join("grub")).unwrap();
        fs::write(target.join("vmlinuz"), b"old kernel").unwrap();
        fs::write(target.join("initramfs.cpio.gz"), b"old initramfs").unwrap();
        fs::write(target.join("drivers/intel.cpio.gz"), b"old intel").unwrap();
        fs::write(target.join("grub/grub.cfg"), b"as it was").unwrap();
        fs::write(target.join("cmdline"), b"quiet video=x\n").unwrap();

        let mut file = File::open(&update).unwrap();
        let header = check(&mut file, &public).unwrap();
        assert_eq!(header.version, "2026.11.25");
        assert_eq!(header.files.len(), 5);
        write_into(&mut file, &header, &target, "2026.11.01", &target.join("incoming"), None).unwrap();

        assert_eq!(fs::read(target.join("vmlinuz")).unwrap(), b"new kernel");
        assert_eq!(
            fs::read(target.join("initramfs.cpio.gz")).unwrap().len(),
            3_000_000
        );
        assert_eq!(
            fs::read(target.join("drivers/intel.cpio.gz")).unwrap(),
            b"new intel"
        );
        // A pack this machine doesn't use isn't added, and what starts
        // the machine is left as it was.
        assert!(!target.join("drivers/gen3.cpio.gz").exists());
        assert_eq!(
            fs::read(target.join("grub/grub.cfg")).unwrap(),
            b"as it was"
        );
        assert_eq!(
            fs::read(target.join("cmdline")).unwrap(),
            b"quiet video=x\n"
        );
        assert_eq!(
            fs::read_to_string(target.join("version")).unwrap(),
            "2026.11.25\n"
        );
        // What the new version replaced is there to go back to, until that
        // version runs.
        let previous = target.join(PREVIOUS);
        assert_eq!(fs::read(previous.join("vmlinuz")).unwrap(), b"old kernel");
        assert_eq!(fs::read_to_string(previous.join("version")).unwrap(), "2026.11.01\n");
        assert!(!leftovers(&target, "2026.11.01").contains(&previous));
        assert!(leftovers(&target, "2026.11.25").contains(&previous));
        // Updated again before that, the version that ran is still the one.
        write_into(&mut file, &header, &target, "2026.11.01", &target.join("incoming"), None).unwrap();
        assert_eq!(fs::read(previous.join("vmlinuz")).unwrap(), b"old kernel");
        // Nothing half-written is left.
        assert!(!target.join("vmlinuz.new").exists());
        fs::remove_dir_all(work).unwrap();
    }

    /// A stick's folder with apps beside its initramfs, for `version`.
    fn with_apps(work: &Path, version: &str) {
        use std::os::unix::fs::PermissionsExt;
        let bin = work.join("root/disk").join(version).join("bin");
        fs::create_dir_all(bin.join("apps")).unwrap();
        fs::write(bin.join("apps/editor"), format!("editor {version}")).unwrap();
        fs::write(bin.join("apps/files"), vec![3u8; 5000]).unwrap();
        fs::write(bin.join("saule-pdf"), b"draws pages").unwrap();
        for program in ["apps/editor", "apps/files", "saule-pdf"] {
            fs::set_permissions(bin.join(program), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn the_apps_go_on_the_disk_and_the_rest_is_the_initramfs() {
        use std::os::unix::fs::PermissionsExt;
        let work = folder("apps");
        fs::create_dir_all(work.join("root")).unwrap();
        with_apps(&work, "2026.12.01");
        let (update, public) = made(&work, "2026.12.01");

        // Installed, two updates ago: the running system's apps, and
        // those of the one before it.
        let target = work.join("target");
        for old in ["2026.10.01", "2026.11.01"] {
            fs::create_dir_all(target.join("disk").join(old).join("bin/apps")).unwrap();
            fs::write(target.join("disk").join(old).join("bin/apps/editor"), old).unwrap();
        }
        fs::write(target.join("vmlinuz"), b"old kernel").unwrap();
        fs::write(target.join("initramfs.cpio.gz"), b"old initramfs").unwrap();

        let mut file = File::open(&update).unwrap();
        let header = check(&mut file, &public).unwrap();
        write_into(&mut file, &header, &target, "2026.11.01", &target.join("incoming"), None).unwrap();

        // The initramfs is the stick's own, with nothing in front of it.
        assert_eq!(
            fs::read(target.join("initramfs.cpio.gz")).unwrap(),
            vec![7u8; 3_000_000]
        );
        let apps = target.join("disk/2026.12.01/bin");
        assert_eq!(
            fs::read(apps.join("apps/editor")).unwrap(),
            b"editor 2026.12.01"
        );
        assert_eq!(fs::read(apps.join("apps/files")).unwrap().len(), 5000);
        assert_eq!(fs::read(apps.join("saule-pdf")).unwrap(), b"draws pages");
        let mode = fs::metadata(apps.join("apps/editor"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        // The running system's apps stay; the ones before them go.
        assert!(target.join("disk/2026.11.01/bin/apps/editor").exists());
        assert!(!target.join("disk/2026.10.01").exists());
        assert!(!target.join("disk/2026.12.01.new").exists());

        // The same update again, by the system it made: its apps are the
        // ones in use, and are left as they are.
        fs::write(apps.join("apps/editor"), b"in use").unwrap();
        write_into(&mut file, &header, &target, "2026.12.01", &target.join("incoming"), None).unwrap();
        assert_eq!(fs::read(apps.join("apps/editor")).unwrap(), b"in use");
        assert!(!target.join("disk/2026.11.01").exists());
        assert!(!target.join("disk/2026.12.01.new").exists());
        fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn an_older_updater_takes_the_same_file_and_starts_it_whole() {
        let work = folder("older");
        fs::create_dir_all(work.join("root")).unwrap();
        with_apps(&work, "2026.12.01");
        let (update, public) = made(&work, "2026.12.01");

        // Nothing in it but the names every updater has known.
        let mut file = File::open(&update).unwrap();
        let header = check(&mut file, &public).unwrap();
        let names: Vec<&str> = header.files.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(
            names,
            [
                "vmlinuz",
                "initramfs.cpio.gz",
                "drivers.list",
                "drivers/gen3.cpio.gz",
                "drivers/intel.cpio.gz"
            ]
        );

        // What such an updater writes as the initramfs: the file whole,
        // which is two archives the kernel unpacks one after the other,
        // the second starting on a whole four bytes.
        let (_, length) = header.files[1];
        let start = header.body_at + header.files[0].1;
        let mut whole = vec![0u8; length as usize];
        file.seek(SeekFrom::Start(start)).unwrap();
        file.read_exact(&mut whole).unwrap();
        let apps = cpio::pack(&work.join("root/disk/2026.12.01")).unwrap();
        assert!(cpio::begins(&whole));
        assert_eq!(apps.len() % 4, 0);
        assert_eq!(&whole[..apps.len()], &apps[..]);
        assert_eq!(&whole[apps.len()..], &vec![7u8; 3_000_000][..]);
        fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn apps_for_another_version_than_the_update_s_are_a_mistake() {
        let work = folder("mismatch");
        fs::create_dir_all(work.join("root")).unwrap();
        with_apps(&work, "2026.12.01");
        let root = work.join("root");
        fs::create_dir_all(root.join("drivers")).unwrap();
        fs::write(root.join("vmlinuz"), b"k").unwrap();
        fs::write(root.join("initramfs.cpio.gz"), b"i").unwrap();
        keygen(&work.join("update.key"), &work.join("update.pub")).unwrap();
        let out = work.join("saule.update");
        assert!(bundle(&out, &root, &work.join("update.key"), "2026.12.02", None).is_err());
        assert!(bundle(&out, &root, &work.join("update.key"), "2026.12.01", None).is_ok());
        fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn an_update_changed_or_signed_by_another_is_refused() {
        let work = folder("refuse");
        let (update, public) = made(&work, "1");

        // One byte of the kernel changed.
        let mut bytes = fs::read(&update).unwrap();
        let at = bytes.windows(10).position(|w| w == b"new kernel").unwrap();
        bytes[at] ^= 1;
        let changed = work.join("changed.update");
        fs::write(&changed, &bytes).unwrap();
        let error = check(&mut File::open(&changed).unwrap(), &public).unwrap_err();
        assert!(error.to_string().contains("not signed"));

        // Another key's public half.
        let other = folder("refuse-other");
        keygen(&other.join("k"), &other.join("p")).unwrap();
        let theirs = fs::read_to_string(other.join("p")).unwrap();
        assert!(check(&mut File::open(&update).unwrap(), &theirs).is_err());

        // Cut short, and not an update at all.
        fs::write(work.join("short"), &bytes[..40]).unwrap();
        assert!(check(&mut File::open(work.join("short")).unwrap(), &public).is_err());
        assert!(check(&mut File::open(&update).unwrap(), "not a key").is_err());

        // The real one is taken.
        assert!(check(&mut File::open(&update).unwrap(), &public).is_ok());
        fs::remove_dir_all(work).unwrap();
        fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn an_older_version_is_held_back_and_the_same_or_newer_taken() {
        assert!(older("2026.12.08.0250", "2026.12.08.1310"));
        assert!(older("2026.11.30.2359", "2026.12.01.0000"));
        assert!(older("2026.12.8", "2026.12.08.1"));
        assert!(!older("2026.12.08.1310", "2026.12.08.1310"));
        assert!(!older("2026.12.09.0001", "2026.12.08.1310"));
        assert!(!older("2026.12.08.1310", "2026.12.08"));
        assert!(!older("2026.12.08", "unknown"));
        assert!(!older("2026.12.08", ""));
        assert!(!older("test", "2026.12.08"));
    }

    #[test]
    fn only_the_system_s_own_files_can_be_in_an_update() {
        assert!(allowed("vmlinuz"));
        assert!(allowed("initramfs.cpio.gz"));
        assert!(allowed("drivers/intel.cpio.gz"));
        assert!(!allowed("grub/grub.cfg"));
        assert!(!allowed("drivers/../../etc/passwd.cpio.gz"));
        assert!(!allowed("drivers/.cpio.gz"));
        assert!(!allowed("/vmlinuz"));
        assert!(!allowed("cmdline"));
    }

    #[test]
    fn a_key_is_not_made_over_another() {
        let work = folder("keygen");
        keygen(&work.join("update.key"), &work.join("update.pub")).unwrap();
        assert!(keygen(&work.join("update.key"), &work.join("update.pub")).is_err());
        assert_eq!(
            fs::read_to_string(work.join("update.pub"))
                .unwrap()
                .trim()
                .len(),
            64
        );
        fs::remove_dir_all(work).unwrap();
    }
}

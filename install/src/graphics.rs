//! The graphics files: what a PC's AMD and NVIDIA chips need beyond the
//! system (`../scripts/build-graphics.sh`), kept apart from an update so
//! that a machine fetches only those of its own chips.
//!
//! A graphics file is signed as an update is, and holds one file:
//!
//! ```text
//!   SAULE-UPDATE 1
//!   version 2026.12.15.2300
//!   file graphics/amd 46137344
//!   end
//!   …a cpio archive of the folder, compressed with zstd…
//!   …64 bytes: the signature…
//! ```
//!
//! Applying one unpacks it into `<version>/<name>/` in [`STORE`], on the
//! data disk, where init loads the drivers from (`../init/src/graphics`).
//! The version's folder of apps has to be on the system partition
//! already: a graphics file is for the system it was built with (NVIDIA's
//! modules are built against its kernel).
//!
//! They were once unpacked beside that version's apps, in
//! `disk/<version>/graphics/<name>/` in the system partition, where a
//! stick and an installed system still have those of their own chips.
//! But NVIDIA's driver is 184 MB unpacked, and after an update the new
//! version's is fetched while the running one's is in use: two of them
//! do not fit in a partition of 512 MiB with the apps of both (#120).
//! The data disk has the room. A version's are let go of with it: when
//! it is neither running nor the version the machine starts next
//! ([`tidy`]).
//!
//! Which ones a machine takes is what init found its chips use
//! (`/run/saule/graphics`, `graphics=` on a chip's line), looked up by
//! the chip's ids in the version's own `graphics.list`: a newer system may
//! have them under other names.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use ed25519_dalek::SigningKey;
use sha2::{Digest, Sha512};

use crate::cpio;
use crate::update::{self, MAGIC, PUBLIC};

/// The name a graphics file's one file has in its header.
pub const PREFIX: &str = "graphics/";
/// What init says of the chips and their drivers.
const STATE: &str = "/run/saule/graphics";
/// The driver chosen for NVIDIA's chips in Settings.
const CHOICE: &str = "/data/system/graphics";
/// Where the running system keeps its partition, read only.
const MOUNTED: &str = "/run/saule/disk";
/// Where graphics files are unpacked, a folder a version. Init reads the
/// same path (`../init/src/graphics/mod.rs`).
pub const STORE: &str = "/data/system/var/lib/graphics";
/// The same, under `/data/system`.
pub const KEPT: &str = "var/lib/graphics";
/// The most a graphics file unpacks to: far more than any is.
const LARGEST: u64 = 4 << 30;

/// Whether `name` may name graphics files: letters, digits, `-`, `_`.
pub fn named(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Make the graphics file `out` of `folder`, named `name`, for `version`,
/// signed with the private key in `key_file`. Compressed by the `zstd`
/// program: this is done where the system is built.
pub fn bundle(
    out: &Path,
    folder: &Path,
    name: &str,
    key_file: &Path,
    version: &str,
) -> io::Result<()> {
    if !named(name) {
        return Err(io::Error::other(format!(
            "{name} is not a name for graphics files"
        )));
    }
    let private = fs::read_to_string(key_file)?;
    let Some(private) = update::key_from_hex(&private) else {
        return Err(io::Error::other(format!(
            "{} is not a signing key",
            key_file.display()
        )));
    };
    let key = SigningKey::from_bytes(&private);
    let archive = cpio::pack(folder)?;
    let mut zstd = Command::new("zstd")
        .args(["-q", "-19", "-T0", "-c"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = zstd.stdin.take().expect("piped");
    let writer = std::thread::spawn(move || input.write_all(&archive));
    let mut packed = Vec::new();
    zstd.stdout
        .take()
        .expect("piped")
        .read_to_end(&mut packed)?;
    writer
        .join()
        .map_err(|_| io::Error::other("zstd failed"))??;
    if !zstd.wait()?.success() {
        return Err(io::Error::other("zstd failed"));
    }

    let head = format!(
        "{MAGIC}\nversion {version}\nfile {PREFIX}{name} {}\nend\n",
        packed.len()
    );
    let mut hash = Sha512::new();
    hash.update(head.as_bytes());
    hash.update(&packed);
    let signature = key
        .sign_prehashed(hash, None)
        .map_err(|_| io::Error::other("could not sign the graphics file"))?;
    let part = out.with_extension("part");
    let mut file = File::create(&part)?;
    file.write_all(head.as_bytes())?;
    file.write_all(&packed)?;
    file.write_all(&signature.to_bytes())?;
    file.sync_all()?;
    fs::rename(&part, out)
}

/// Apply the graphics file in `path` to this machine: unpacked to the
/// data disk, for a version on its system partition.
pub fn apply(path: &Path) -> io::Result<()> {
    // Only for a system installed on this machine's disk.
    if update::system_device().is_none() {
        return Err(io::Error::other(
            "This computer has no installed Saule Linux.",
        ));
    }
    let partition = Path::new(MOUNTED);
    let store = Path::new(STORE);
    let next = fs::read_to_string(partition.join("version")).unwrap_or_default();
    tidy(store, &[&update::running_version(), next.trim()]);
    let name = apply_to(path, partition, store)?;
    println!("done {name}");
    Ok(())
}

/// The graphics file in `path`, checked and unpacked into `store`, for a
/// version on the system partition mounted at `partition`. Its name.
pub fn apply_to(path: &Path, partition: &Path, store: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let header = update::check(&mut file, PUBLIC)?;
    let [(file_name, length)] = header.files.as_slice() else {
        return Err(io::Error::other(
            "This is not a graphics file for Saule Linux.",
        ));
    };
    let Some(name) = file_name.strip_prefix(PREFIX).filter(|name| named(name)) else {
        return Err(io::Error::other(
            "This is not a graphics file for Saule Linux.",
        ));
    };
    let written = unpack_into(
        &mut header.sums.over(&mut file),
        header.body_at,
        *length,
        &header.version,
        name,
        partition,
        store,
    );
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    written.map_err(|error| {
        if update::full(&error) {
            io::Error::new(
                io::ErrorKind::StorageFull,
                "There isn't enough space on the disk for the graphics files.",
            )
        } else {
            error
        }
    })?;
    Ok(name.to_string())
}

/// The archive at `at`, `length` long, into `store` as `<version>/<name>`,
/// for the version whose apps are in `partition`: whole beside the old,
/// then in its place.
fn unpack_into(
    file: &mut (impl Read + Seek),
    at: u64,
    length: u64,
    version: &str,
    name: &str,
    partition: &Path,
    store: &Path,
) -> io::Result<()> {
    let tree = partition.join("disk").join(version);
    if version.is_empty() || version.contains('/') || !tree.is_dir() {
        return Err(io::Error::other(format!(
            "This computer has no Saule Linux {version} for these graphics files."
        )));
    }
    let folder = store.join(version);
    fs::create_dir_all(&folder)?;
    let place = folder.join(name);
    let part = folder.join(format!("{name}.new"));
    let _ = fs::remove_dir_all(&part);
    file.seek(SeekFrom::Start(at))?;
    let compressed = BufReader::new(Read::take(&mut *file, length));
    let mut archive = ruzstd::StreamingDecoder::new(compressed)
        .map_err(|_| io::Error::other("The graphics file is damaged."))?;
    // One cut short is taken away at once: a full disk was left fuller by
    // it, and stayed so until the next try (#120).
    if let Err(error) = cpio::unpack(&mut archive, LARGEST, &part) {
        let _ = fs::remove_dir_all(&part);
        return Err(if update::full(&error) {
            error
        } else {
            io::Error::other("The graphics file is damaged.")
        });
    }
    let _ = fs::remove_dir_all(&place);
    fs::rename(&part, &place)?;
    File::open(&folder)?.sync_all()
}

/// The versions' folders in `store` but those in `keep`, and whatever an
/// unpacking cut short left, let go of. Nothing of a version goes while
/// one of those to keep is not known.
pub(crate) fn tidy(store: &Path, keep: &[&str]) {
    let known = keep.iter().all(|version| !version.is_empty());
    for entry in fs::read_dir(store).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if known && !keep.contains(&name.as_str()) {
            let _ = fs::remove_dir_all(entry.path());
            continue;
        }
        for each in fs::read_dir(entry.path()).into_iter().flatten().flatten() {
            if each.file_name().to_string_lossy().ends_with(".new") {
                let _ = fs::remove_dir_all(each.path());
            }
        }
    }
}

/// The ids of the chips init found using or wanting graphics files
/// (`vendor:device`), from `state`; with NVIDIA's own driver `chosen`,
/// those it could be used for as well (`nvidia=`), on nouveau until its
/// files are here.
fn chips_with_graphics(state: &str, chosen: bool) -> Vec<String> {
    state
        .lines()
        .filter(|line| line.starts_with("chip "))
        .filter(|line| {
            line.split(' ').any(|word| {
                word.starts_with("graphics=") || (chosen && word.starts_with("nvidia="))
            })
        })
        .filter_map(|line| line.split(' ').nth(2).map(String::from))
        .collect()
}

/// The graphics files `id` takes, by `list` (`graphics.list`).
fn listed(list: &str, id: &str) -> Option<String> {
    let (vendor, device) = id.split_once(':')?;
    list.lines()
        .map(|line| line.split('#').next().unwrap_or(""))
        .find_map(|line| {
            let mut words = line.split_whitespace();
            let (ids, graphics) = (words.next()?, words.next()?);
            let (v, d) = ids.split_once(':')?;
            (v.eq_ignore_ascii_case(vendor) && (d == "*" || d.eq_ignore_ascii_case(device)))
                .then(|| graphics.to_string())
        })
}

/// The graphics files this machine's chips take in `version` that its
/// folder in `partition` does not have, nor `store`.
fn wanted_in(
    state: &str,
    chosen: bool,
    partition: &Path,
    store: &Path,
    version: &str,
) -> Vec<String> {
    let tree = partition.join("disk").join(version);
    let list = fs::read_to_string(tree.join("graphics.list")).unwrap_or_default();
    let there = |name: &str| {
        store.join(version).join(name).join("version").is_file()
            || tree.join("graphics").join(name).join("version").is_file()
    };
    let mut names: Vec<String> = Vec::new();
    for id in chips_with_graphics(state, chosen) {
        if let Some(name) = listed(&list, &id) {
            if !names.contains(&name) && !there(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// The graphics files this machine takes for `version` and does not have.
pub fn wanted(version: &str) -> Vec<String> {
    let state = fs::read_to_string(STATE).unwrap_or_default();
    let chosen = fs::read_to_string(CHOICE).is_ok_and(|choice| choice.trim() == "nvidia");
    wanted_in(
        &state,
        chosen,
        Path::new(MOUNTED),
        Path::new(STORE),
        version,
    )
}

/// The same for a system being installed: its partition mounted at
/// `partition`, and its data's `system` folder.
pub fn wanted_on(partition: &Path, system: &Path, version: &str) -> Vec<String> {
    let state = fs::read_to_string(STATE).unwrap_or_default();
    wanted_in(&state, false, partition, &system.join(KEPT), version)
}

/// The graphics files this machine's chips use, by name (a stick has
/// them all; the installer copies these).
pub fn in_use() -> Vec<String> {
    in_use_in(&fs::read_to_string(STATE).unwrap_or_default())
}

fn in_use_in(state: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for word in state
        .lines()
        .filter(|line| line.starts_with("chip "))
        .flat_map(|line| line.split(' '))
    {
        if let Some(name) = word.strip_prefix("graphics=") {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// Whether `path` (a file's path from the stick's top) is in a graphics
/// folder this machine does not use.
pub fn left_out(path: &str, used: &[String]) -> bool {
    let mut parts = Path::new(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy());
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(disk), Some(_version), Some(graphics), Some(name))
            if disk == "disk" && graphics == "graphics" =>
        {
            !used.iter().any(|used| *used == name)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATE: &str = "\
choice automatic
chip 0000:00:02.0 8086:191b kernel screen
chip 0000:01:00.0 1002:6798 radeon graphics=amd screen
chip 0000:02:00.0 10de:139b nvidia nvidia=nvidia-580 graphics=nvidia-580 laptop
chip 0000:03:00.0 10de:1c82 nouveau nvidia=nvidia-580
";

    /// `data` as a zstd frame of blocks stored as they are; not `whole`,
    /// its second half left out, as a download cut short.
    fn stored(data: &[u8], whole: bool) -> Vec<u8> {
        // The magic, no content size, a window of 128 KiB.
        let mut out = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x38];
        let chunks: Vec<&[u8]> = data.chunks(1000).collect();
        let count = if whole {
            chunks.len()
        } else {
            chunks.len() / 2
        };
        for (index, chunk) in chunks[..count].iter().enumerate() {
            let last = whole && index + 1 == count;
            let header = ((chunk.len() as u32) << 3) | u32::from(last);
            out.extend_from_slice(&header.to_le_bytes()[..3]);
            out.extend_from_slice(chunk);
        }
        out
    }

    /// Graphics files cut short are taken away, and the whole ones there
    /// before are left as they were (#120).
    #[test]
    fn graphics_files_cut_short_leave_nothing_behind() {
        let work = std::env::temp_dir().join(format!("saule-graphics-cut-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        let driver = work.join("driver");
        fs::create_dir_all(driver.join("lib")).unwrap();
        fs::write(driver.join("version"), b"580\n").unwrap();
        fs::write(driver.join("lib/libnvidia.so"), vec![9u8; 20_000]).unwrap();
        let archive = cpio::pack(&driver).unwrap();
        let partition = work.join("partition");
        let store = work.join("store");
        fs::create_dir_all(partition.join("disk/2026.12.16")).unwrap();

        let unpack = |bytes: Vec<u8>| {
            let path = work.join("graphics");
            fs::write(&path, &bytes).unwrap();
            let mut file = File::open(&path).unwrap();
            unpack_into(
                &mut file,
                0,
                bytes.len() as u64,
                "2026.12.16",
                "nvidia-580",
                &partition,
                &store,
            )
        };
        unpack(stored(&archive, true)).unwrap();
        let place = store.join("2026.12.16/nvidia-580");
        assert_eq!(
            fs::read(place.join("lib/libnvidia.so")).unwrap().len(),
            20_000
        );

        assert!(unpack(stored(&archive, false)).is_err());
        assert!(!store.join("2026.12.16/nvidia-580.new").exists());
        assert!(place.join("version").is_file(), "the whole ones are kept");
        let _ = fs::remove_dir_all(&work);
    }

    /// A version's graphics files go when it is neither running nor the
    /// next to start; none go while either is not known (#120).
    #[test]
    fn graphics_files_go_with_their_version() {
        let store =
            std::env::temp_dir().join(format!("saule-graphics-tidy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&store);
        for version in ["2026.12.15.2306", "2026.12.15.2328", "2026.12.16.1127"] {
            fs::create_dir_all(store.join(version).join("nvidia-580")).unwrap();
        }
        fs::create_dir_all(store.join("2026.12.16.1127/nvidia-580.new")).unwrap();
        tidy(&store, &["2026.12.16.1127", ""]);
        assert!(store.join("2026.12.15.2306").is_dir());
        assert!(!store.join("2026.12.16.1127/nvidia-580.new").exists());
        tidy(&store, &["2026.12.16.1127", "2026.12.15.2328"]);
        assert!(!store.join("2026.12.15.2306").exists());
        assert!(store.join("2026.12.15.2328/nvidia-580").is_dir());
        assert!(store.join("2026.12.16.1127/nvidia-580").is_dir());
        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn a_machine_takes_what_its_chips_use() {
        assert_eq!(in_use_in(STATE), ["amd", "nvidia-580"]);
        assert_eq!(
            chips_with_graphics(STATE, false),
            ["1002:6798", "10de:139b"]
        );
        // NVIDIA's own chosen: the chip on nouveau wants its files too.
        assert_eq!(
            chips_with_graphics(STATE, true),
            ["1002:6798", "10de:139b", "10de:1c82"]
        );
        let partition = std::env::temp_dir().join(format!("saule-graphics-{}", std::process::id()));
        let tree = partition.join("disk/2027.01.01.0000");
        fs::create_dir_all(tree.join("graphics/amd")).unwrap();
        fs::write(tree.join("graphics/amd/version"), "amd\n").unwrap();
        // The newer system calls NVIDIA's files for the chip otherwise.
        fs::write(
            tree.join("graphics.list"),
            "1002:* amd\n10de:139b nvidia-580b\n",
        )
        .unwrap();
        let store = partition.join("store");
        assert_eq!(
            wanted_in(STATE, false, &partition, &store, "2027.01.01.0000"),
            ["nvidia-580b"]
        );
        // Downloaded to the data disk: not wanted again (#120).
        fs::create_dir_all(store.join("2027.01.01.0000/nvidia-580b")).unwrap();
        fs::write(store.join("2027.01.01.0000/nvidia-580b/version"), "580\n").unwrap();
        assert!(wanted_in(STATE, false, &partition, &store, "2027.01.01.0000").is_empty());
        let _ = fs::remove_dir_all(&partition);
    }

    #[test]
    fn the_installer_leaves_out_what_is_not_used() {
        let used = vec!["amd".to_string()];
        assert!(!left_out(
            "disk/2026.12.15/graphics/amd/firmware/radeon/x.bin.zst",
            &used
        ));
        assert!(left_out(
            "disk/2026.12.15/graphics/nvidia-620/lib/libEGL_nvidia.so.0",
            &used
        ));
        assert!(!left_out("disk/2026.12.15/bin/apps/files", &used));
        assert!(!left_out("disk/2026.12.15/graphics.list", &used));
    }

    #[test]
    fn a_signed_graphics_file_unpacks_into_its_versions_folder() {
        if Command::new("zstd").arg("--version").output().is_err() {
            return;
        }
        let base = std::env::temp_dir().join(format!("saule-graphics-file-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let folder = base.join("amd");
        fs::create_dir_all(folder.join("firmware/radeon")).unwrap();
        fs::write(folder.join("firmware/radeon/R700_rlc.bin.zst"), b"firmware").unwrap();
        std::os::unix::fs::symlink(
            "R700_rlc.bin.zst",
            folder.join("firmware/radeon/R710_rlc.bin.zst"),
        )
        .unwrap();
        fs::write(folder.join("version"), "amd\n").unwrap();
        let key = base.join("key");
        fs::write(&key, "11".repeat(32)).unwrap();
        let out = base.join("amd.graphics");
        bundle(&out, &folder, "amd", &key, "2026.12.15.2300").unwrap();

        let mut file = File::open(&out).unwrap();
        let header = update::check(&mut file, &public_of(&key)).unwrap();
        assert_eq!(
            header.files,
            [("graphics/amd".to_string(), header.files[0].1)]
        );
        let partition = base.join("partition");
        let store = base.join("store");
        // No folder for that version: refused.
        assert!(unpack_into(
            &mut file,
            header.body_at,
            header.files[0].1,
            &header.version,
            "amd",
            &partition,
            &store
        )
        .is_err());
        fs::create_dir_all(partition.join("disk/2026.12.15.2300")).unwrap();
        unpack_into(
            &mut file,
            header.body_at,
            header.files[0].1,
            &header.version,
            "amd",
            &partition,
            &store,
        )
        .unwrap();
        let unpacked = store.join("2026.12.15.2300/amd");
        assert_eq!(
            fs::read(unpacked.join("firmware/radeon/R710_rlc.bin.zst")).unwrap(),
            b"firmware"
        );
        assert!(unpacked.join("version").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    fn public_of(key: &Path) -> String {
        let private = update::key_from_hex(&fs::read_to_string(key).unwrap()).unwrap();
        SigningKey::from_bytes(&private)
            .verifying_key()
            .to_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

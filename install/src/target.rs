//! Installing onto this machine's disk.
//!
//! `saule-install install DISK` erases the disk and makes it boot Saule
//! Linux, from what is on the stick the machine was started from. In
//! order, so that a disk is only bootable once all of it is there:
//!
//! 1. a new partition table, and nothing else in the first megabyte;
//! 2. the system's file system, and into it the kernel, the initramfs,
//!    the one graphics driver pack this machine's chip needs, and GRUB's
//!    configuration;
//! 3. the data's file system, and in it what the person told the installer
//!    (`answers.rs`: who the machine is for, the password, the keyboard's
//!    layout), and a note when the disk had Windows on it: its clock keeps
//!    local time;
//! 4. GRUB, which is what makes the machine start any of it: for UEFI in
//!    the partition at the end of the disk, copied from the stick's own,
//!    and for a BIOS in the disk's first sectors, last of all.
//!
//! With `--beside BYTES` the disk is shared with the system that is on it:
//! instead of 1, room is made in it (`beside.rs`), and 4 leaves what starts
//! the other system where it is.
//!
//! With `--keep-data`, on a disk that has Saule Linux already: the same
//! without 1, and with no new file system in 3. The system is written
//! again and what was kept stays, but for the answers given this time.
//!
//! What it is doing goes to standard output a line at a time, for the
//! installer's window to show:
//!
//! ```text
//!   plan prepare system data boot     the steps there will be
//!   step prepare | room | system | data | software | boot | newest
//!   moved 42             how far along making room is, in percent
//!   copied 42            how much of the system is on the disk, in percent
//!   driver gen3          the pack chosen (or `driver none`)
//!   version 2027.1.2     what is installed, after `newest`
//!   done
//! ```
//!
//! An error is one line on standard error and exit code 1. The window shows
//! the line as it is, so each is a sentence said to a person.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::answers::Answers;
use crate::beside;
use crate::disks::{self, Contents, Disk};
use crate::drivers;
use crate::grub::{self, Grub};
use crate::layout::{self, Layout, Partition, DATA_LABEL, MEDIUM_LABEL, SYSTEM_LABEL, TABLE_AT};
use crate::sys::{self, Format, Mounted};

/// Where the stick and the new system are mounted meanwhile.
const MEDIUM_AT: &str = "/run/saule/medium";
const TARGET_AT: &str = "/run/saule/target";
const DATA_AT: &str = "/run/saule/target-data";

/// The kernel options an installed system starts with when the stick
/// doesn't say (its `cmdline` file).
const DEFAULT_OPTIONS: &str = "quiet";

pub struct Request<'a> {
    pub disk: &'a str,
    pub way: Way,
    /// A folder laid out as the stick is, instead of the stick itself.
    pub from: Option<&'a Path>,
    /// What the person told the installer.
    pub answers: Answers,
    /// The newest version instead of the stick's, where a network has it.
    pub newest: bool,
}

/// What becomes of what is on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// All of it erased.
    Erase,
    /// Saule Linux is there, and its data stays.
    Keep,
    /// Another system is there, and stays: this many bytes are Saule
    /// Linux's (`beside.rs`).
    Beside(u64),
}

pub fn say(line: &str) {
    println!("{line}");
    let _ = io::stdout().flush();
}

fn refuse<T>(why: impl Into<String>) -> io::Result<T> {
    Err(io::Error::other(why.into()))
}

/// The disk called `name`, if it may be written to.
pub fn chosen(name: &str) -> io::Result<Disk> {
    let disk = match disks::find(name) {
        Some(disk) => disk,
        None => return refuse("That disk is no longer there."),
    };
    if disk.contents == Contents::Medium {
        return refuse("That is the USB stick this computer was started from.");
    }
    if sys::in_use(&disk.name) {
        return refuse("The disk is in use.");
    }
    Ok(disk)
}

/// The stick, or the folder standing in for it.
pub struct Medium {
    at: PathBuf,
    _mounted: Option<Mounted>,
}

impl Medium {
    pub fn find(from: Option<&Path>) -> io::Result<Medium> {
        if let Some(folder) = from {
            return Ok(Medium {
                at: folder.to_path_buf(),
                _mounted: None,
            });
        }
        let mounted = mount_medium()?;
        Ok(Medium {
            at: mounted.path().to_path_buf(),
            _mounted: Some(mounted),
        })
    }

    pub fn path(&self) -> &Path {
        &self.at
    }
}

pub fn install(request: &Request) -> io::Result<()> {
    install_on(request).map_err(|error| in_words(error, request.disk, request.from.is_none()))
}

/// `error` as it is shown to somebody: one of the system's own ("Input/output
/// error") says nothing of what to do. `sticks`: the installation reads a
/// stick, which may have been pulled out.
fn in_words(error: io::Error, disk: &str, sticks: bool) -> io::Error {
    let Some(number) = error.raw_os_error() else {
        return error;
    };
    eprintln!("saule-install: {error}");
    let gone = |contents: bool| !disks::all().iter().any(|each| {
        if contents { each.contents == Contents::Medium } else { each.name == disk }
    });
    io::Error::other(if gone(false) {
        "The disk is no longer connected.".to_string()
    } else if sticks && gone(true) {
        "The USB drive was removed. Connect it again, then choose Try Again.".to_string()
    } else if number == libc::ENOSPC {
        "There isn't enough space on the disk.".to_string()
    } else if matches!(number, libc::EIO | libc::EROFS | libc::ENXIO | libc::ENODEV) {
        "The USB drive or the disk could not be read or written. It may be damaged. Try again, or use another one.".to_string()
    } else {
        format!("The installation could not be completed ({error}).")
    })
}

fn install_on(request: &Request) -> io::Result<()> {
    say("step prepare");

    let disk = chosen(request.disk)?;
    // Started by UEFI, the disk gets a GPT (see gpt.rs: a tablet's
    // firmware finds no EFI system partition in an MBR); by a BIOS, an MBR.
    let uefi = crate::efi::uefi();
    let planned = if uefi {
        crate::gpt::layout(disk.sectors)
    } else {
        Layout::disk(disk.sectors)
    };
    let Some(layout) = planned else {
        return refuse(format!(
            "The disk is too small: Saule Linux needs {} MB.",
            layout::SMALLEST_DISK / 2048
        ));
    };

    // All that is needed of the stick is found before the disk is touched.
    let stick = Medium::find(request.from)?;
    let medium = stick.path();
    let starter = Starter::on(medium)?;
    let system = System::on(medium)?;
    say(&format!(
        "driver {}",
        system.pack.as_deref().unwrap_or("none")
    ));

    // What there is to do, for how far along each step is.
    let mut plan = vec!["prepare"];
    plan.extend(matches!(request.way, Way::Beside(_)).then_some("room"));
    plan.extend(["system", "data"]);
    plan.extend(medium.join("tools/usr").is_dir().then_some("software"));
    plan.push("boot");
    plan.extend(request.newest.then_some("newest"));
    say(&format!("plan {}", plan.join(" ")));
    let _ = fs::remove_file(crate::newest::SKIP);

    let mut whole = File::options().read(true).write(true).open(&disk.device)?;

    let mut windows = matches!(disk.contents, Contents::Windows | Contents::WindowsAndLinux);
    let mut ours = beside::shares(&mut whole, disk.sectors);
    let (system_device, data_device) = match request.way {
        Way::Keep => (kept_system(&disk)?, None),
        Way::Beside(bytes) => {
            starter.check_beside(uefi)?;
            windows = beside::others(&mut whole, disk.sectors).iter().any(|name| name == "Windows");
            say("step room");
            let made = beside::make(&mut whole, disk.sectors, uefi, bytes, &mut |at| say(&format!("moved {at}")))?;
            sys::reread_partitions(&whole)?;
            ours = Some(made);
            let devices = (made.system.number, made.data.number);
            (partition_device(&disk, devices.0), Some(partition_device(&disk, devices.1)))
        }
        Way::Erase => {
            ours = None;
            if uefi {
                crate::gpt::write(&mut whole, &layout, disk.sectors)?;
                sys::reread_partitions(&whole)?;
            } else {
                write_table(&mut whole, &layout)?;
            }
            (partition_device(&disk, 1), Some(partition_device(&disk, 2)))
        }
    };
    sys::wait_for(&system_device)?;
    if let Some(device) = &data_device {
        sys::wait_for(device)?;
    }

    say("step system");
    sys::format(
        &system_device,
        None,
        SYSTEM_LABEL,
        Format::System { from: None },
    )?;
    let target = Mounted::new(&system_device, Path::new(TARGET_AT), false)?;
    system.copy_to(target.path())?;
    target.unmount()?;

    say("step data");
    // Where the command-line tools are left, after: the data disk made
    // now, or the one kept.
    let tools_device = data_device.clone().or_else(|| {
        disks::labelled_partition(&disk, DATA_LABEL).map(|(number, _)| partition_device(&disk, number))
    });
    match data_device {
        Some(data_device) => {
            sys::format(&data_device, None, DATA_LABEL, Format::Data)?;
            let clock = match (windows, ours.is_some()) {
                (true, true) => Clock::Shared,
                (true, false) => Clock::Local,
                _ => Clock::Utc,
            };
            settle(&data_device, clock, &request.answers)?;
        }
        // The data kept: only what was answered this time is written.
        None if !request.answers.is_empty() || Path::new(NETWORKS).is_file() => {
            let Some((number, _)) = disks::labelled_partition(&disk, DATA_LABEL) else {
                return refuse("The disk has no data partition to keep the answers on.");
            };
            settle(&partition_device(&disk, number), Clock::Utc, &request.answers)?;
        }
        None => {}
    }
    if let Some(device) = tools_device {
        bring_tools(&device, medium)?;
        bring_packages(&device, medium)?;
        bring_report_key(&device, medium)?;
    }

    say("step boot");
    if request.way == Way::Erase {
        write_efi(&mut whole, layout.efi, request.from)?;
        if !uefi {
            starter.grub.write(&mut whole, &layout.table())?;
        }
        enter_whole(&mut whole, &disk);
    } else {
        starter.put(&mut whole, &disk, ours.as_ref(), &system_device, request.from)?;
    }
    crate::menu::settle_on(&disk, Path::new(TARGET_AT), Path::new(DATA_AT))?;
    // SAFETY: a plain system call.
    unsafe { libc::sync() };

    // The stick's version is on the disk and starts. A newer one may take
    // its place; whatever stands in the way of that, this one stays.
    if request.newest {
        say("step newest");
        let there = system.version().unwrap_or_default();
        match bring_newest(&disk, &system_device, &there) {
            Ok(version) => say(&format!("version {version}")),
            Err(error) => say(&format!("version {there} ({error})")),
        }
    }

    say("done");
    Ok(())
}

/// The two partitions mounted for `newest::bring`.
fn bring_newest(disk: &Disk, system_device: &Path, there: &str) -> io::Result<String> {
    let Some((number, _)) = disks::labelled_partition(disk, DATA_LABEL) else {
        return refuse("The disk has no data partition.");
    };
    let target = Mounted::new(system_device, Path::new(TARGET_AT), false)?;
    let data = Mounted::new(&partition_device(disk, number), Path::new(DATA_AT), false)?;
    let brought = crate::newest::bring(target.path(), data.path(), there);
    data.unmount()?;
    target.unmount()?;
    brought
}

/// What makes a computer start a disk: GRUB, for each way of starting, as
/// the stick has it.
pub struct Starter {
    grub: Grub,
    folder: PathBuf,
}

impl Starter {
    pub fn on(medium: &Path) -> io::Result<Starter> {
        let folder = medium.join("grub");
        Ok(Starter {
            grub: Grub::read(&folder)?,
            folder,
        })
    }

    /// GRUB for UEFI, that goes in a folder beside the other systems'.
    fn program(&self) -> PathBuf {
        let bits = crate::efi::bits();
        self.folder.join(if bits == 32 { "besideia32.efi" } else { "besidex64.efi" })
    }

    /// That the stick has the GRUB for a disk that is shared.
    fn check_beside(&self, uefi: bool) -> io::Result<()> {
        if uefi && !self.program().is_file() {
            return refuse("The USB stick has no GRUB for UEFI on it.");
        }
        if !uefi {
            Grub::read_beside(&self.folder)?;
        }
        Ok(())
    }

    /// Have the computer start the Saule Linux that is on `disk`, whose
    /// partitions stay as they are. Beside another system (`ours`) nothing
    /// of that one's is written over.
    pub fn put(
        &self,
        whole: &mut File,
        disk: &Disk,
        ours: Option<&beside::Ours>,
        system_device: &Path,
        from: Option<&Path>,
    ) -> io::Result<()> {
        let gpt = has_gpt(whole);
        if let Some(ours) = ours {
            let names = beside::others(whole, disk.sectors);
            let target = Mounted::new(system_device, Path::new(TARGET_AT), false)?;
            if gpt {
                self.beside_by_uefi(whole, disk, system_device, &names, target.path())?;
            } else {
                let grub = Grub::read_beside(&self.folder)?;
                beside::start_by_bios(whole, &grub, ours, &names, target.path())?;
            }
            return target.unmount();
        }

        // GRUB for a BIOS goes where a GPT is: on such a disk only the
        // firmware's GRUB starts it.
        if let Some(esp) = efi_partition(&disk.device) {
            // An EFI system partition that isn't the one made here is
            // somebody else's too.
            if beside::is_own_esp(whole, esp) {
                write_efi(whole, esp, from)?;
            } else {
                if disks::labelled_partition(disk, SYSTEM_LABEL).is_none() {
                    return refuse("The disk has no system partition to start.");
                }
                let names = beside::others(whole, disk.sectors);
                let target = Mounted::new(system_device, Path::new(TARGET_AT), false)?;
                self.beside_by_uefi(whole, disk, system_device, &names, target.path())?;
                return target.unmount();
            }
        }
        if !gpt {
            self.grub.write_keeping_table(whole)?;
        }
        enter_whole(whole, disk);
        Ok(())
    }

    /// GRUB's two pieces as they are on the disk now, among the system's
    /// files: what tells later whether the disk is still started by them
    /// (`Grub::renew`).
    pub fn keep_beside(&self, system_device: &Path) -> io::Result<()> {
        let target = Mounted::new(system_device, Path::new(TARGET_AT), false)?;
        fs::write(target.path().join("grub/core.img"), &self.grub.core)?;
        fs::write(target.path().join("grub/boot.img"), &self.grub.boot)?;
        target.unmount()
    }

    fn beside_by_uefi(
        &self,
        whole: &mut File,
        disk: &Disk,
        system_device: &Path,
        names: &[String],
        target: &Path,
    ) -> io::Result<()> {
        let Some(esp) = crate::gpt::entries(whole).into_iter().find(|entry| entry.system) else {
            return refuse("The disk has no EFI system partition.");
        };
        let bits = crate::efi::bits();
        // What GRUB finds them by is read from the partitions themselves:
        // the disk as a whole shows what it did when it was first read, and
        // the system's partition has been made anew since.
        let esp_device = partition_device(disk, esp.number);
        beside::start_by_uefi(
            &esp_device,
            &self.program(),
            bits,
            &beside::ext_id(&File::open(system_device)?)?,
            &beside::fat_id(&File::open(&esp_device)?)?,
            names,
            target,
        )?;
        say(&format!("firmware {}", crate::efi::register(whole, beside::loader(bits))));
        Ok(())
    }
}

/// The firmware's own list: a tablet's shows a built-in disk only through
/// it. A disk not in it still boots where the firmware looks for itself,
/// so this does not stop an installation.
///
/// GRUB also at Windows' boot manager's place, which some firmware starts
/// and nothing else (an Inspiron 7559's). Whether or not the installer
/// itself was started by UEFI: started by the firmware's legacy BIOS, it
/// has just written the EFI system partition again, and a disk with a GPT
/// gets no GRUB for a BIOS. Left without GRUB there, such a machine had
/// nothing it would start, and the installer said it had finished
/// (saule-linux#124). Only on a disk that is Saule Linux's alone: beside
/// Windows that file is Windows'.
fn enter_whole(whole: &mut File, disk: &Disk) {
    let mut file = crate::efi::loader(crate::efi::bits());
    let esp = crate::gpt::entries(whole).into_iter().find(|entry| entry.system);
    if let Some(esp) = esp {
        let said = crate::efi::as_windows(&partition_device(disk, esp.number));
        if said.starts_with("GRUB also") {
            file = crate::efi::WINDOWS;
        }
        say(&format!("firmware {said}"));
    }
    say(&format!("firmware {}", crate::efi::register(whole, file)));
}

/// Take Saule Linux off a disk it shares: the computer starts the other
/// system again, by itself, before the partitions go.
pub fn remove(name: &str) -> io::Result<()> {
    let disk = chosen(name)?;
    let mut whole = File::options().read(true).write(true).open(&disk.device)?;
    let Some(ours) = beside::shares(&mut whole, disk.sectors) else {
        return refuse("Saule Linux is alone on this disk. Install another system to replace it.");
    };
    if has_gpt(&mut whole) {
        if let Some(esp) = crate::gpt::entries(&mut whole).into_iter().find(|entry| entry.system) {
            if let Some(unique) = esp.unique {
                say(&format!("firmware {}", crate::efi::forget(unique)));
            }
            beside::give_back_folder(&partition_device(&disk, esp.number))?;
        }
    } else {
        beside::give_back_first(&mut whole, &ours)?;
    }
    beside::unmake(&mut whole, disk.sectors)?;
    sys::reread_partitions(&whole)?;
    say("done");
    Ok(())
}

/// The command-line tools the stick carries, unpacked (`tools/`, made by
/// scripts/mktools.sh), copied onto the data disk where the installed
/// system keeps what is installed (init's `software.rs`): there at the
/// first start, not unpacked then. Every file root's; links as links. A
/// stick without them leaves nothing.
fn bring_tools(data_device: &Path, medium: &Path) -> io::Result<()> {
    let from = medium.join("tools");
    if !from.join("usr").is_dir() {
        return Ok(());
    }
    say("step software");
    let total = tree_bytes(&from, &mut std::collections::HashSet::new()).max(1);
    let data = Mounted::new(data_device, Path::new(TARGET_AT), false)?;
    let into = data.path().join("system");
    fs::create_dir_all(&into)?;
    let mut progress = Progress {
        copied: 0,
        said: 0,
        total,
        buffer: vec![0u8; 1 << 20],
        linked: std::collections::HashMap::new(),
    };
    copy_tree(&from, &into, &mut progress)?;
    data.unmount()
}

/// The packages of the system's own a stick without the command-line
/// tools carries (`packages/`, as `pkg fetch` lays a folder out: the web
/// engine, `saule-webkit`), left where saule-system installs from at the
/// first start (its `tools.rs`); the Ubuntu libraries they need come from
/// Ubuntu's archive with the rest of the tools. A stick without them
/// leaves nothing.
fn bring_packages(data_device: &Path, medium: &Path) -> io::Result<()> {
    let from = medium.join(PACKAGES);
    if !from.join("index").is_file() {
        return Ok(());
    }
    let data = Mounted::new(data_device, Path::new(TARGET_AT), false)?;
    place_packages(&from, &data.path().join("system"))?;
    data.unmount()
}

/// Where the stick keeps them, and where on the data disk's `system`
/// they are left.
const PACKAGES: &str = "packages";
const INCOMING: &str = "var/cache/pkg/incoming";

fn place_packages(from: &Path, system: &Path) -> io::Result<()> {
    let into = system.join(INCOMING);
    fs::create_dir_all(&into)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        let wanted = name == "index" || name.to_string_lossy().ends_with(".deb");
        if wanted && entry.file_type()?.is_file() {
            fs::copy(entry.path(), into.join(&name))?;
        }
    }
    Ok(())
}

/// The key system reports are sent with (saule-system's `send.rs`), when
/// the stick carries one (`saule-report.key`, put there by `make
/// usb-image` from `keys/`; never in an update, which is public): onto
/// the data disk, root's alone, so the machine sends its reports from the
/// first start. A stick without one leaves nothing.
fn bring_report_key(data_device: &Path, medium: &Path) -> io::Result<()> {
    let Ok(key) = fs::read(medium.join(REPORT_KEY)) else {
        return Ok(());
    };
    if !is_private_key(&key) {
        return Ok(());
    }
    let data = Mounted::new(data_device, Path::new(TARGET_AT), false)?;
    let into = data.path().join("system");
    fs::create_dir_all(&into)?;
    keep_secret(&into.join("report.key"), &key)?;
    data.unmount()
}

/// The report key's name on the stick.
const REPORT_KEY: &str = "saule-report.key";

fn is_private_key(text: &[u8]) -> bool {
    String::from_utf8_lossy(text).trim_start().starts_with("-----BEGIN OPENSSH PRIVATE KEY-----")
}

/// `bytes` written to `path`, readable by its owner alone from the
/// moment it exists, root's.
pub(crate) fn keep_secret(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    let part = path.with_extension("part");
    let _ = fs::remove_file(&part);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&part, path)
}

struct Progress {
    copied: u64,
    said: u64,
    total: u64,
    buffer: Vec<u8>,
    /// A file under several names (hard links: Ubuntu's coreutils is one
    /// program under a hundred), by its device and number: where it was
    /// first copied to, which its other names are linked to.
    linked: std::collections::HashMap<(u64, u64), PathBuf>,
}

/// The bytes of the files under `folder`, a file under several names
/// once.
fn tree_bytes(folder: &Path, seen: &mut std::collections::HashSet<(u64, u64)>) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    let mut bytes = 0;
    for entry in entries.flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => bytes += tree_bytes(&entry.path(), seen),
            Ok(kind) if kind.is_file() => {
                if let Ok(meta) = entry.metadata() {
                    if meta.nlink() < 2 || seen.insert((meta.dev(), meta.ino())) {
                        bytes += meta.len();
                    }
                }
            }
            _ => {}
        }
    }
    bytes
}

/// Everything under `from` into `into`, over what is there (a disk kept
/// from before has the tools of then), as root's.
fn copy_tree(from: &Path, into: &Path, progress: &mut Progress) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    for entry in fs::read_dir(from)?.flatten() {
        let source = entry.path();
        let target = into.join(entry.file_name());
        let kind = entry.file_type()?;
        let there = fs::symlink_metadata(&target).ok();
        if kind.is_dir() {
            if there.as_ref().is_some_and(|meta| !meta.is_dir()) {
                fs::remove_file(&target)?;
            }
            fs::create_dir_all(&target)?;
            own(&target);
            copy_tree(&source, &target, progress)?;
            continue;
        }
        // A file or a link where a file or a link was: that one goes, so
        // nothing is written through an old link. A folder stays.
        match there {
            Some(meta) if meta.is_dir() => continue,
            Some(_) => fs::remove_file(&target)?,
            None => {}
        }
        if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&source)?, &target)?;
            own(&target);
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let meta = entry.metadata()?;
        let mode = meta.permissions().mode() & 0o777;
        if meta.nlink() > 1 {
            let key = (meta.dev(), meta.ino());
            if let Some(first) = progress.linked.get(&key) {
                fs::hard_link(first, &target)?;
                continue;
            }
            progress.linked.insert(key, target.clone());
        }
        let mut input = File::open(&source)?;
        let mut output = File::create(&target)?;
        loop {
            let count = input.read(&mut progress.buffer)?;
            if count == 0 {
                break;
            }
            output.write_all(&progress.buffer[..count])?;
            progress.copied += count as u64;
            if progress.copied - progress.said >= 4 << 20 {
                progress.said = progress.copied;
                say(&format!("copied {}", progress.copied * 100 / progress.total));
            }
        }
        fs::set_permissions(&target, fs::Permissions::from_mode(mode))?;
        own(&target);
    }
    Ok(())
}

/// Make `path` root's, a link itself and not what it points at.
fn own(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    if let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
        // SAFETY: a NUL-terminated path that outlives the call.
        unsafe { libc::lchown(name.as_ptr(), 0, 0) };
    }
}

/// Mount the stick's file system: the partition labelled as one.
fn mount_medium() -> io::Result<Mounted> {
    for disk in disks::all() {
        if disk.contents != Contents::Medium {
            continue;
        }
        if let Some((number, _)) = disks::labelled_partition(&disk, MEDIUM_LABEL) {
            return Mounted::new(&partition_device(&disk, number), Path::new(MEDIUM_AT), true);
        }
    }
    refuse("The USB stick Saule Linux is installed from was not found. Is it still plugged in?")
}

/// How long the stick may take to show up after the kernel has started:
/// the BIOS read the system off it, but Linux finds USB drives seconds
/// into its own start, and a slow stick many seconds in (the HP Mini's
/// took 13.7 once, when it was asked the old way, and the graphics driver
/// pack was given up on at 8: the whole session drew on the processor).
/// It is there, since the machine started from it, so this is waited out
/// only when it was pulled out.
const STICK_APPEARS: Duration = Duration::from_secs(25);

/// Unpack the graphics driver pack this machine's chip needs over the
/// running system, from the stick it started from: what GRUB does for an
/// installed system, done late for the stick, which can't know the chip
/// when it is made. Init runs this before it starts the installer, so the
/// installer and the system tried from the stick draw on the GPU too.
///
/// Prints the pack's name, or `none`. Needs `zcat` and `cpio` (the
/// image's BusyBox tools); without them, or without a pack for the chip,
/// the screen is drawn on the CPU, as it always can be.
pub fn live_drivers() -> io::Result<()> {
    let deadline = Instant::now() + STICK_APPEARS;
    let medium = loop {
        match mount_medium() {
            Ok(medium) => break medium,
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    };

    let list = fs::read_to_string(medium.path().join("drivers.list")).unwrap_or_default();
    let pack = drivers::pack_for(&list, &drivers::chips(), |pack| {
        medium.path().join(overlay(pack)).is_file()
    });
    let Some(pack) = pack else {
        say("none");
        return Ok(());
    };

    let archive = medium.path().join(overlay(&pack));
    let unpack = format!(
        "{BUSYBOX} zcat '{}' | {BUSYBOX} cpio -idmu",
        archive.display()
    );
    let status = Command::new(BUSYBOX)
        .args(["sh", "-c", &unpack])
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return refuse(format!("The {pack} driver pack could not be unpacked."));
    }

    say(&pack);
    Ok(())
}

/// The image's command-line tools.
const BUSYBOX: &str = "/usr/bin/busybox";

/// GRUB for UEFI, from the stick's partition for it into the disk's own,
/// `into`. Installing from a folder rather than a stick takes `efi.img`
/// beside the folder, when there is one.
fn write_efi(whole: &mut File, into: Partition, from: Option<&Path>) -> io::Result<()> {
    if let Some(folder) = from {
        let image = folder.with_file_name("efi.img");
        if !image.is_file() {
            return Ok(());
        }
        return grub::write_efi(whole, into, &mut File::open(image)?);
    }

    for stick in disks::all() {
        if stick.contents != Contents::Medium {
            continue;
        }
        if let Some(from) = efi_partition(&stick.device) {
            let mut source = File::open(&stick.device)?;
            source.seek(SeekFrom::Start(from.offset()))?;
            return grub::write_efi(whole, into, &mut source.take(from.bytes()));
        }
    }
    refuse("The USB stick has no GRUB for UEFI on it.")
}

/// The EFI system partition of the disk at `device`, as its table (GPT
/// or MBR) lists it.
pub(crate) fn efi_partition(device: &Path) -> Option<Partition> {
    crate::gpt::entries(&mut File::open(device).ok()?)
        .into_iter()
        .find(|entry| entry.system)
        .map(|entry| entry.partition)
}

/// Whether the disk has a GPT: its MBR only protects one.
pub(crate) fn has_gpt(whole: &mut File) -> bool {
    let mut sector = [0u8; 512];
    whole.seek(SeekFrom::Start(0)).is_ok()
        && whole.read_exact(&mut sector).is_ok()
        && layout::partitions_in(&sector).iter().any(|(kind, _)| *kind == 0xEE)
}

pub fn partition_device(disk: &Disk, number: u32) -> PathBuf {
    Path::new("/dev").join(layout::partition_name(&disk.name, number))
}

/// The system partition of a disk that has Saule Linux on it, to be
/// written again in place.
fn kept_system(disk: &Disk) -> io::Result<PathBuf> {
    if disk.contents != Contents::System {
        return refuse("The disk has no Saule Linux on it to keep the files of.");
    }
    match disks::labelled_partition(disk, SYSTEM_LABEL) {
        Some((number, _)) => Ok(partition_device(disk, number)),
        None => refuse("The disk has no system partition to install into."),
    }
}

/// What a PC's own clock shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
    Utc,
    /// Local time, from the Windows that was there: until it is set.
    Local,
    /// Local time for good, for the Windows that is there.
    Shared,
}

/// What a new system finds on its data disk before anything has run:
/// the answers given to the installer, and what the PC's clock shows.
///
/// Windows sets a PC's own clock to local time, where Linux expects UTC.
/// A machine that had Windows on it is taken to have its clock that way
/// still: said in a file on the new data disk, which init reads once the
/// person has chosen a time zone (`clock` in ../init/src/system.rs), so
/// the time comes out right without anyone having to set it.
fn settle(data_device: &Path, clock: Clock, answers: &Answers) -> io::Result<()> {
    let data = Mounted::new(data_device, Path::new(TARGET_AT), false)?;
    let note = match clock {
        Clock::Utc => None,
        Clock::Local => Some("local\n"),
        Clock::Shared => Some("shared\n"),
    };
    if let Some(note) = note {
        let folder = data.path().join("system");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("clock"), note)?;
    }
    answers.keep(data.path())?;
    keep_networks(Path::new(NETWORKS), &data.path().join("system"))?;
    data.unmount()
}

/// Where the stick's system keeps the Wi-Fi networks joined, with their
/// passwords (`../system/src/wifi.rs`), while it has no disk to.
const NETWORKS: &str = "/run/saule/wifi.conf";

/// The networks joined in the installer, for the new system to join: into
/// its data disk's `system`, root's alone to read.
fn keep_networks(from: &Path, system: &Path) -> io::Result<()> {
    let known = fs::read_to_string(from).unwrap_or_default();
    if !known.contains("network={") {
        return Ok(());
    }
    fs::create_dir_all(system)?;
    keep_secret(&system.join("wifi.conf"), known.as_bytes())
}

/// A new partition table on `whole`, and zeros over the rest of the first
/// megabyte: the boot code of whatever was there, and the start of a GPT
/// if it had one, which the kernel would otherwise still find. Then the
/// kernel reads the table.
fn write_table(whole: &mut File, layout: &Layout) -> io::Result<()> {
    let mut start = vec![0u8; 1 << 20];
    start[TABLE_AT..512].copy_from_slice(&layout.table());
    whole.seek(SeekFrom::Start(0))?;
    whole.write_all(&start)?;
    whole.sync_all()?;
    sys::reread_partitions(whole)
}

/// What the stick has for the system partition, and what this machine
/// takes of it.
pub struct System {
    medium: PathBuf,
    /// Files copied as they are, by their path on both.
    files: Vec<String>,
    /// The graphics driver pack for this machine's chip, if the stick has
    /// it.
    pack: Option<String>,
    /// The kernel's options.
    options: String,
}

impl System {
    pub fn on(medium: &Path) -> io::Result<System> {
        let mut files = Vec::new();
        for needed in [
            "vmlinuz",
            "initramfs.cpio.gz",
            "grub/boot.img",
            "grub/core.img",
        ] {
            if !medium.join(needed).is_file() {
                return refuse(format!("The USB stick is missing {needed}."));
            }
            files.push(needed.to_string());
        }
        // Kept beside the system: what a later repair would go by.
        for optional in ["cmdline", "drivers.list"] {
            if medium.join(optional).is_file() {
                files.push(optional.to_string());
            }
        }

        let list = fs::read_to_string(medium.join("drivers.list")).unwrap_or_default();
        let pack = drivers::pack_for(&list, &drivers::chips(), |pack| {
            medium.join(overlay(pack)).is_file()
        });
        if let Some(pack) = &pack {
            files.push(overlay(pack));
        }
        // The apps, which stay on the disk and are read from there
        // (../init/src/disk.rs): the folder for the stick's version.
        let mut apps = Vec::new();
        collect(medium, Path::new(APPS), &mut apps);
        // Of the graphics files, those of this machine's chips.
        let used = crate::graphics::in_use();
        apps.retain(|path| !crate::graphics::left_out(path, &used));
        apps.sort();
        files.extend(apps);

        let options = fs::read_to_string(medium.join("cmdline"))
            .map(|text| text.trim().to_string())
            .unwrap_or_else(|_| DEFAULT_OPTIONS.to_string());

        Ok(System {
            medium: medium.to_path_buf(),
            files,
            pack,
            options,
        })
    }

    /// Copy it all into the file system mounted at `target`, saying how
    /// far along it is, and write GRUB's configuration for it.
    pub fn copy_to(&self, target: &Path) -> io::Result<()> {
        let total: u64 = self
            .files
            .iter()
            .map(|file| fs::metadata(self.medium.join(file)).map_or(0, |meta| meta.len()))
            .sum();
        let mut copied = 0u64;
        let mut last_said = 0u64;
        let mut buffer = vec![0u8; 1 << 20];

        for file in &self.files {
            let to = target.join(file);
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?;
            }
            let mut source = File::open(self.medium.join(file))?;
            let mut out = File::create(&to)?;
            // A program stays one.
            out.set_permissions(source.metadata()?.permissions())?;
            loop {
                let count = source.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                out.write_all(&buffer[..count])?;
                copied += count as u64;
                // Every four megabytes: often enough for a bar to move.
                if copied - last_said >= 4 << 20 {
                    last_said = copied;
                    say(&format!("copied {}", copied * 100 / total.max(1)));
                }
            }
            out.sync_all()?;
        }

        let overlays: Vec<String> = self
            .pack
            .iter()
            .map(|pack| format!("/{}", overlay(pack)))
            .collect();
        fs::write(
            target.join("grub/grub.cfg"),
            grub::config(&self.options, &overlays),
        )?;
        // As an update leaves it: what an update later goes by.
        if let Some(version) = self.version() {
            fs::write(target.join("version"), format!("{version}\n"))?;
        }
        say("copied 100");
        Ok(())
    }

    /// The stick's version: its apps' folder is named by it.
    pub fn version(&self) -> Option<String> {
        self.files.iter().find_map(|file| {
            let version = file.strip_prefix(APPS)?.strip_prefix('/')?.split('/').next()?;
            Some(version.to_string())
        })
    }
}

/// Where the apps are, on the stick and on the disk.
const APPS: &str = "disk";

/// Every file under `under` in `medium`, by its path from `medium`.
fn collect(medium: &Path, under: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(medium.join(under)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = under.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => collect(medium, &path, out),
            // A link to a file is copied as the file.
            Ok(kind) if kind.is_file() || (kind.is_symlink() && entry.path().is_file()) => {
                out.push(path.to_string_lossy().into_owned())
            }
            _ => {}
        }
    }
}

/// Where a driver pack is, on the stick and on the disk.
fn overlay(pack: &str) -> String {
    format!("drivers/{pack}.cpio.gz")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_report_key_is_kept_for_root_alone_and_only_a_key_is_taken() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("saule-report-key-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let key = b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n";
        assert!(super::is_private_key(key));
        assert!(!super::is_private_key(b"ssh-ed25519 AAAA public half"));
        super::keep_secret(&base.join("report.key"), key).unwrap();
        assert_eq!(std::fs::read(base.join("report.key")).unwrap(), key);
        let mode = std::fs::metadata(base.join("report.key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_stick_s_own_packages_are_left_where_the_system_installs_from() {
        let base = std::env::temp_dir().join(format!("saule-packages-{}", std::process::id()));
        let (from, system) = (base.join("packages"), base.join("system"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("index"), "saule-webkit\t2.54\tlibc6\tsaule-webkit_2.54_amd64.deb\n").unwrap();
        std::fs::write(from.join("saule-webkit_2.54_amd64.deb"), b"a package").unwrap();
        std::fs::write(from.join("notes.txt"), b"not a package").unwrap();
        super::place_packages(&from, &system).unwrap();
        let incoming = system.join("var/cache/pkg/incoming");
        assert!(incoming.join("index").is_file());
        assert_eq!(std::fs::read(incoming.join("saule-webkit_2.54_amd64.deb")).unwrap(), b"a package");
        assert!(!incoming.join("notes.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_tools_are_copied_with_their_links_and_never_through_an_old_one() {
        let base = std::env::temp_dir().join(format!("saule-tools-{}", std::process::id()));
        let (from, into, outside) = (base.join("tools"), base.join("system"), base.join("outside"));
        std::fs::create_dir_all(from.join("usr/bin")).unwrap();
        std::fs::create_dir_all(into.join("usr/bin")).unwrap();
        std::fs::write(from.join("usr/bin/zsh"), b"a shell").unwrap();
        std::os::unix::fs::symlink("zsh", from.join("usr/bin/rzsh")).unwrap();
        std::fs::write(&outside, b"mine").unwrap();
        std::os::unix::fs::symlink(&outside, into.join("usr/bin/zsh")).unwrap();
        std::fs::hard_link(from.join("usr/bin/zsh"), from.join("usr/bin/zsh5")).unwrap();
        let mut progress = super::Progress {
            copied: 0,
            said: 0,
            total: 1,
            buffer: vec![0; 64],
            linked: std::collections::HashMap::new(),
        };
        super::copy_tree(&from, &into, &mut progress).unwrap();
        assert_eq!(std::fs::read(into.join("usr/bin/zsh")).unwrap(), b"a shell");
        assert_eq!(std::fs::read(&outside).unwrap(), b"mine");
        assert_eq!(std::fs::read_link(into.join("usr/bin/rzsh")).unwrap(), std::path::Path::new("zsh"));
        assert_eq!(super::tree_bytes(&from, &mut std::collections::HashSet::new()), 7);
        use std::os::unix::fs::MetadataExt;
        let ino = |p: &str| std::fs::metadata(into.join(p)).unwrap().ino();
        assert_eq!(ino("usr/bin/zsh"), ino("usr/bin/zsh5"));
        let _ = std::fs::remove_dir_all(&base);
    }

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("saule-install-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("grub")).unwrap();
        fs::create_dir_all(path.join("drivers")).unwrap();
        path
    }

    fn stick(name: &str) -> PathBuf {
        let medium = folder(name);
        fs::write(medium.join("vmlinuz"), vec![1u8; 5000]).unwrap();
        fs::write(medium.join("initramfs.cpio.gz"), vec![2u8; 9000]).unwrap();
        fs::write(medium.join("grub/boot.img"), vec![3u8; 512]).unwrap();
        fs::write(medium.join("grub/core.img"), vec![4u8; 30_000]).unwrap();
        fs::write(medium.join("grub/grub.cfg"), "the stick's own\n").unwrap();
        fs::write(medium.join("cmdline"), "quiet console=tty1\n").unwrap();
        medium
    }

    #[test]
    fn the_system_is_copied_with_a_configuration_of_its_own() {
        let medium = stick("copy-from");
        let target = folder("copy-to");

        {
            use std::os::unix::fs::PermissionsExt;
            let bin = medium.join("disk/2026.12.01/bin");
            fs::create_dir_all(bin.join("apps")).unwrap();
            fs::write(bin.join("apps/editor"), b"an app").unwrap();
            fs::write(bin.join("saule-pdf"), b"a tool").unwrap();
            fs::set_permissions(bin.join("apps/editor"), fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        let system = System::on(&medium).unwrap();
        assert_eq!(system.options, "quiet console=tty1");
        system.copy_to(&target).unwrap();

        assert_eq!(fs::read(target.join("vmlinuz")).unwrap().len(), 5000);
        assert_eq!(
            fs::read(target.join("initramfs.cpio.gz")).unwrap().len(),
            9000
        );
        assert_eq!(
            fs::read(target.join("grub/core.img")).unwrap().len(),
            30_000
        );
        // The apps, where they are on the stick, and still programs.
        assert_eq!(
            fs::read(target.join("disk/2026.12.01/bin/apps/editor")).unwrap(),
            b"an app"
        );
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(target.join("disk/2026.12.01/bin/apps/editor"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        assert_eq!(
            fs::read(target.join("disk/2026.12.01/bin/saule-pdf")).unwrap(),
            b"a tool"
        );
        // Not the stick's, which starts the installer.
        assert_eq!(
            fs::read_to_string(target.join("grub/grub.cfg")).unwrap(),
            grub::config("quiet console=tty1", &[])
        );

        fs::remove_dir_all(medium).unwrap();
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn a_stick_missing_the_kernel_is_refused() {
        let medium = stick("no-kernel");
        fs::remove_file(medium.join("vmlinuz")).unwrap();
        assert!(System::on(&medium).is_err());
        fs::remove_dir_all(medium).unwrap();
    }

    #[test]
    fn without_a_cmdline_file_the_system_starts_quietly() {
        let medium = stick("no-cmdline");
        fs::remove_file(medium.join("cmdline")).unwrap();
        assert_eq!(System::on(&medium).unwrap().options, "quiet");
        fs::remove_dir_all(medium).unwrap();
    }
}

//! The start menu of an installed computer, GRUB's, kept as it is meant to
//! be: at each start and as the password changes (`saule-install menu`,
//! run by saule-system), after installing, and after a repair.
//!
//! **Changing an entry asks for the password.** Any entry starts with
//! nothing asked. Before one is edited or GRUB's command line opened, GRUB
//! asks who it is (the account's short name) and for the password, where
//! there is one. What it checks against is in a file of its own beside
//! `grub.cfg` ([`PASSWORD`], root's alone to read), made of the hash that
//! `saule-password` keeps for it (`account/start`), so the configuration a
//! computer starts by isn't written as a password changes. Without that
//! file, or with one that is damaged, everything starts as ever.
//!
//! GRUB's keyboard is the American one, whatever layout is chosen: the
//! password is typed as its characters are on that. One with characters it
//! hasn't can't be typed there, and then no entry can be changed: that is
//! done from the system, or with the stick.
//!
//! **A weak computer** ([`weak`]) starts its kernel with
//! `mitigations=off`; every other has nothing added.
//!
//! **GRUB itself** has to know how to ask. A computer installed when it
//! didn't is given the one its version brings (`share/grub` of the apps'
//! folder), once: [`MADE`] says which it has. That is done only after the
//! new version has shown a screen, and so that a power cut at any moment
//! leaves the old one or the new ([`Grub::renew`]; on the EFI partition a
//! file renamed over the old). Until it is done nothing is asked, as before.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use crate::beside;
use crate::disks::{self, Disk};
use crate::grub::Grub;
use crate::layout::{DATA_LABEL, SYSTEM_LABEL};
use crate::sys::Mounted;
use crate::target::{efi_partition, has_gpt, keep_secret, partition_device};
use crate::update;

/// What GRUB checks a password against, on the system's partition.
const PASSWORD: &str = "grub/password.cfg";
/// Which GRUB the disk has. 1, or no such file: one that can't ask.
const MADE: &str = "grub/made";
const KNOWS_PASSWORDS: u32 = 2;

const CONFIG: &str = "grub/grub.cfg";
const ASKS: &str = "if [ -s $prefix/password.cfg ]; then source $prefix/password.cfg; fi";
const UNRESTRICTED: &str = " --unrestricted";
const NO_MITIGATIONS: &str = "mitigations=off";
/// Above the entries where that option is this file's doing.
const NOTE: &str = "# A weak computer: mitigations=off (install/src/menu.rs).";

/// The programs UEFI firmware starts, for either kind.
const PROGRAMS: [&str; 2] = ["BOOTX64.EFI", "BOOTIA32.EFI"];
/// GRUB in the place of Windows' boot manager, under its folder.
const AS_WINDOWS: &str = "bootmgfw.efi";

/// A computer with less than 3 GB of memory, or two threads or fewer: the
/// rule the web engine and the apps have for one (`small_computer` in
/// ../web/src/engine.c).
pub fn weak() -> bool {
    // SAFETY: plain system calls.
    let (pages, size, threads) = unsafe {
        (
            libc::sysconf(libc::_SC_PHYS_PAGES),
            libc::sysconf(libc::_SC_PAGESIZE),
            libc::sysconf(libc::_SC_NPROCESSORS_ONLN),
        )
    };
    is_weak(pages.max(0) as u64 * size.max(0) as u64, threads.max(0) as u64)
}

fn is_weak(memory: u64, threads: u64) -> bool {
    (memory > 0 && memory < 3 << 30) || (1..=2).contains(&threads)
}

/// GRUB's configuration `text` as it is meant to be: what is there already
/// stays, options added by hand too. With `asks`, GRUB can be asked to ask.
fn brought(text: &str, asks: bool, weak: bool) -> String {
    let ours = text.lines().any(|line| line == NOTE);
    let mut lines: Vec<String> = Vec::new();
    let mut entries = false;
    for line in text.lines() {
        if line == NOTE || line == ASKS {
            continue;
        }
        let begins = line.trim_start();
        if begins.starts_with("menuentry ") {
            if !entries {
                entries = true;
                lines.extend(asks.then(|| ASKS.to_string()));
                lines.extend(weak.then(|| NOTE.to_string()));
            }
            let open = line.strip_suffix('{').filter(|_| !line.contains(UNRESTRICTED));
            lines.push(match open {
                Some(open) => format!("{}{UNRESTRICTED} {{", open.trim_end()),
                None => line.to_string(),
            });
        } else if begins.starts_with("linux /vmlinuz") {
            let mut line = line.to_string();
            if ours {
                line = line.replace(&format!(" {NO_MITIGATIONS}"), "");
            }
            if weak && !line.contains(" mitigations=") {
                line = format!("{line} {NO_MITIGATIONS}");
            }
            lines.push(line);
        } else {
            lines.push(line.to_string());
        }
    }
    if weak && !lines.iter().any(|line| line.contains(NO_MITIGATIONS) && !line.starts_with('#')) {
        // Something else is said about them, by hand.
        lines.retain(|line| line != NOTE);
    }
    if lines.first().is_some_and(|first| first.starts_with("set timeout_style=")) {
        lines.insert(0, crate::grub::CLEAR.to_string());
    }
    let mut all = lines.join("\n");
    if text.ends_with('\n') {
        all.push('\n');
    }
    all
}

/// The file GRUB checks a password against, for the person of `account`:
/// empty where there is no password, or none known of here yet (set before
/// this, and not typed since).
fn password_for(account: &Path) -> String {
    let read = |name: &str| fs::read_to_string(account.join(name)).unwrap_or_default();
    let (kept, line) = (read("password"), read("start"));
    let Some(hash) = saule_password::menus(&kept, &line) else {
        return String::new();
    };
    let user = read("user");
    let user = Some(user.trim())
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)))
        .unwrap_or("user");
    // Who may, last, and only once GRUB has taken the password: a file cut
    // short, or a GRUB that doesn't know how, asks nobody.
    format!("if password_pbkdf2 {user} {hash}; then\nset superusers=\"{user}\"\nfi\n")
}

fn made(target: &Path) -> u32 {
    fs::read_to_string(target.join(MADE)).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(1)
}

/// The disk of `target`, the system's partition, has the GRUB this version
/// has.
fn is_new(target: &Path) -> io::Result<()> {
    put(target, MADE, format!("{KNOWS_PASSWORDS}\n").as_bytes())
}

/// What there is to write in `target` for it to be as it is meant to be:
/// the configuration and the password's file, each where it differs.
fn wanted(target: &Path, account: &Path, weak: bool) -> io::Result<(Option<String>, Option<String>)> {
    let asks = made(target) >= KNOWS_PASSWORDS;
    let config = fs::read_to_string(target.join(CONFIG))?;
    let new = brought(&config, asks, weak);
    let password = if asks { password_for(account) } else { String::new() };
    let there = fs::read(target.join(PASSWORD)).unwrap_or_default();
    Ok((
        (new != config).then_some(new),
        (there != password.as_bytes()).then_some(password),
    ))
}

/// Write it. Whether there was anything.
pub fn settle(target: &Path, account: &Path, weak: bool) -> io::Result<bool> {
    let (config, password) = wanted(target, account, weak)?;
    let any = config.is_some() || password.is_some();
    if let Some(password) = password {
        let file = target.join(PASSWORD);
        if password.is_empty() {
            fs::remove_file(&file)?;
        } else {
            keep_secret(&file, password.as_bytes())?;
        }
    }
    if let Some(config) = config {
        put(target, CONFIG, config.as_bytes())?;
    }
    if any {
        File::open(target.join("grub"))?.sync_all()?;
    }
    Ok(any)
}

/// `bytes` as the file `name` of `folder`: the old one or the new,
/// whenever the power goes.
fn put(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let to = folder.join(name);
    let part = folder.join(format!("{name}.new"));
    let written = fs::write(&part, bytes)
        .and_then(|()| File::open(&part)?.sync_all())
        .and_then(|()| fs::rename(&part, &to));
    if written.is_err() {
        let _ = fs::remove_file(&part);
    }
    written
}

/// After installing on `disk`, or repairing it, with the stick's GRUB: the
/// menu settled, for the person on its data partition.
pub fn settle_on(disk: &Disk, target_at: &Path, data_at: &Path) -> io::Result<()> {
    on(disk, target_at, data_at, true)
}

/// After the password was reset from the stick: the same, with the GRUB
/// the disk has.
pub fn settle_with(disk: &Disk, target_at: &Path, data_at: &Path) -> io::Result<()> {
    on(disk, target_at, data_at, false)
}

fn on(disk: &Disk, target_at: &Path, data_at: &Path, new: bool) -> io::Result<()> {
    let device = |label: &str| {
        disks::labelled_partition(disk, label)
            .map(|(number, _)| partition_device(disk, number))
            .ok_or_else(|| io::Error::other("The disk has no Saule Linux on it."))
    };
    let target = Mounted::new(&device(SYSTEM_LABEL)?, target_at, false)?;
    let data = Mounted::new(&device(DATA_LABEL)?, data_at, true)?;
    if new {
        is_new(target.path())?;
    }
    settle(target.path(), &data.path().join("account"), weak())?;
    data.unmount()?;
    target.unmount()
}

/// `saule-install menu`: of the system running.
pub fn run() -> io::Result<()> {
    let mounted = Path::new(update::MOUNTED);
    let running = update::running_version();
    let account = Path::new("/data/account");
    if running.is_empty() || !mounted.join("version").is_file() || !mounted.join(CONFIG).is_file() {
        // Started from the stick, or not from a disk at all.
        return Ok(());
    }
    let programs = mounted.join("disk").join(&running).join("share/grub");
    let old = made(mounted) < KNOWS_PASSWORDS && programs.join("core.img").is_file();
    let differs = |(config, password): (Option<String>, Option<String>)| config.is_some() || password.is_some();
    if !old && !differs(wanted(mounted, account, weak())?) {
        return Ok(());
    }
    let renews = old && update::shown();
    let Some((disk, number)) = disks::all()
        .into_iter()
        .find_map(|disk| disks::labelled_partition(&disk, SYSTEM_LABEL).map(|(number, _)| (disk, number)))
    else {
        return Ok(());
    };
    let target = Mounted::writable(&partition_device(&disk, number), Path::new(update::TARGET_AT))?;
    if renews {
        match renew(&disk, &programs, target.path()) {
            Ok(()) => println!("GRUB is this version's"),
            Err(error) => eprintln!("GRUB stays as it was: {error}"),
        }
    }
    if settle(target.path(), account, weak())? {
        println!("the start menu is up to date");
    }
    target.unmount()
}

/// This version's GRUB (`programs`) for a disk with nobody else on it.
fn renew(disk: &Disk, programs: &Path, target: &Path) -> io::Result<()> {
    let mut whole = File::options().read(true).write(true).open(&disk.device)?;
    if beside::shares(&mut whole, disk.sectors).is_some() {
        return Err(io::Error::other("the disk is shared"));
    }
    let new = Grub::read(programs)?;
    if let Some(esp) = efi_partition(&disk.device).filter(|esp| beside::is_own_esp(&whole, *esp)) {
        let number = crate::gpt::entries(&mut whole)
            .into_iter()
            .find(|entry| entry.partition == esp)
            .map(|entry| entry.number);
        if let Some(number) = number {
            let mounted = Mounted::fat(&partition_device(disk, number), Path::new("/run/saule/efi"))?;
            into_boot(mounted.path(), programs)?;
            mounted.unmount()?;
        }
    }
    if !has_gpt(&mut whole) {
        new.renew(&Grub::read(&target.join("grub"))?, &mut whole)?;
    }
    for (name, bytes) in [("grub/core.img", &new.core), ("grub/boot.img", &new.boot)] {
        put(target, name, bytes)?;
    }
    is_new(target)
}

/// GRUB for UEFI on the EFI partition mounted at `esp`. FAT gives the new
/// file the old one's name in one write. The copy in Windows' place
/// (`efi::as_windows`), which is the one most firmware starts, goes first:
/// it is known for GRUB's by being the same as the other.
fn into_boot(esp: &Path, programs: &Path) -> io::Result<()> {
    let folder = esp.join("EFI/BOOT");
    let windows = esp.join("EFI/Microsoft/Boot");
    for name in PROGRAMS {
        let new = fs::read(programs.join(name))?;
        let Ok(old) = fs::read(folder.join(name)) else { continue };
        if old == new {
            continue;
        }
        if fs::read(windows.join(AS_WINDOWS)).is_ok_and(|there| there == old) {
            put(&windows, AS_WINDOWS, &new)?;
        }
        put(&folder, name, &new)?;
    }
    // SAFETY: a plain system call.
    unsafe { libc::sync() };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_weak_computer_is_one_of_little_memory_or_few_threads() {
        assert!(is_weak(1 << 30, 4)); // the tablet
        assert!(is_weak(1 << 30, 2)); // the netbook
        assert!(is_weak(16 << 30, 2));
        assert!(!is_weak(16 << 30, 8));
        assert!(!is_weak(0, 0));
    }

    #[test]
    fn a_configuration_is_brought_up_to_date_and_then_stays() {
        let old = crate::grub::config("quiet", &["/drivers/intel.cpio.gz".into()]);
        let strong = brought(&old, true, false);
        assert_eq!(strong.matches("\" --unrestricted {\n").count(), 3);
        assert_eq!(strong.matches(ASKS).count(), 1);
        assert!(strong.find(ASKS) < strong.find("menuentry"));
        assert!(!strong.contains("mitigations"));
        assert_eq!(brought(&strong, true, false), strong);
        // Nothing else has changed.
        assert_eq!(strong.replace(UNRESTRICTED, "").replace(&format!("{ASKS}\n"), ""), old);

        let weak = brought(&strong, true, true);
        assert_eq!(weak.matches("quiet mitigations=off\n").count(), 1);
        assert_eq!(weak.matches(" mitigations=off").count() - 1, 3);
        assert_eq!(brought(&weak, true, true), weak);
        // The disk in another computer.
        assert_eq!(brought(&weak, true, false), strong);

        // One from before the screen was wiped first.
        assert_eq!(brought(old.strip_prefix("clear\n").unwrap(), true, false), strong);

        // A GRUB that can't ask isn't told to.
        assert!(!brought(&old, false, false).contains("password"));
    }

    #[test]
    fn what_was_set_by_hand_stays() {
        let own = crate::grub::config("quiet mitigations=off", &[]);
        assert_eq!(brought(&own, true, false).matches("mitigations=off").count(), 3);
        let own = crate::grub::config("quiet mitigations=auto,nosmt", &[]);
        let weak = brought(&own, true, true);
        assert!(!weak.contains("mitigations=off"));
        assert_eq!(brought(&weak, true, true), weak);
    }

    #[test]
    fn the_menu_goes_with_the_password() {
        let work = std::env::temp_dir().join(format!("saule-menu-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        let (target, account) = (work.join("target"), work.join("account"));
        fs::create_dir_all(target.join("grub")).unwrap();
        fs::create_dir_all(&account).unwrap();
        fs::write(target.join(CONFIG), crate::grub::config("quiet", &[])).unwrap();
        fs::write(account.join("user"), "ada\n").unwrap();

        // With the old GRUB the menu only says that entries are anybody's.
        let kept = saule_password::keep_with("one", b"0123456789abcdef", 10);
        fs::write(account.join("password"), &kept).unwrap();
        fs::write(account.join("start"), saule_password::for_menu(&kept, "one").unwrap()).unwrap();
        assert!(settle(&target, &account, false).unwrap());
        assert!(!target.join(PASSWORD).exists());

        is_new(&target).unwrap();
        assert!(settle(&target, &account, false).unwrap());
        let file = fs::read_to_string(target.join(PASSWORD)).unwrap();
        assert!(file.starts_with("if password_pbkdf2 ada grub.pbkdf2.sha512.60000."));
        assert!(file.ends_with("; then\nset superusers=\"ada\"\nfi\n"));
        let mode = fs::metadata(target.join(PASSWORD)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!settle(&target, &account, false).unwrap());

        // A password set by something that knows nothing of this: not the
        // old one's any more.
        fs::write(account.join("password"), saule_password::keep("two").unwrap()).unwrap();
        assert!(settle(&target, &account, false).unwrap());
        assert!(!target.join(PASSWORD).exists());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn the_firmware_s_programs_are_replaced_where_they_are() {
        let work = std::env::temp_dir().join(format!("saule-menu-efi-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        let (esp, programs) = (work.join("esp"), work.join("programs"));
        fs::create_dir_all(esp.join("EFI/BOOT")).unwrap();
        fs::create_dir_all(&programs).unwrap();
        for name in PROGRAMS {
            fs::write(programs.join(name), b"new").unwrap();
        }
        fs::write(esp.join("EFI/BOOT/BOOTX64.EFI"), b"old").unwrap();
        fs::create_dir_all(esp.join("EFI/Microsoft/Boot")).unwrap();
        let windows = esp.join("EFI/Microsoft/Boot/bootmgfw.efi");
        fs::write(&windows, b"old").unwrap();
        into_boot(&esp, &programs).unwrap();
        assert_eq!(fs::read(esp.join("EFI/BOOT/BOOTX64.EFI")).unwrap(), b"new");
        assert_eq!(fs::read(&windows).unwrap(), b"new");
        assert!(!esp.join("EFI/BOOT/BOOTIA32.EFI").exists());
        assert_eq!(fs::read_dir(esp.join("EFI/BOOT")).unwrap().count(), 1);
        // What isn't GRUB there is somebody else's.
        fs::write(esp.join("EFI/BOOT/BOOTX64.EFI"), b"old").unwrap();
        fs::write(&windows, b"Windows").unwrap();
        into_boot(&esp, &programs).unwrap();
        assert_eq!(fs::read(&windows).unwrap(), b"Windows");
        fs::remove_dir_all(&work).unwrap();
    }
}

//! A PC's AMD and NVIDIA graphics chips, given their drivers as the
//! machine starts.
//!
//! Intel's driver is in the kernel and has its chip before init runs.
//! AMD's and NVIDIA's are modules, kept on the disk with their firmware
//! (`scripts/build-graphics.sh`) and loaded only on a machine with such a
//! chip, so that no other pays for them in memory:
//!
//!   disk/<version>/modules/<release>/   the kernel's modules: amdgpu,
//!                                       radeon, nouveau and what they
//!                                       need
//!   disk/<version>/firmware/            nouveau's firmware
//!   disk/<version>/graphics.list        which graphics files a chip takes
//!   disk/<version>/graphics/<name>/     the graphics files: `amd` (the
//!                                       Radeons' firmware), `nvidia-580`
//!                                       and `nvidia-620` (NVIDIA's own)
//!
//! A stick has all the graphics files; an installed system those of its
//! own chips, which the system downloads when they are missing (a chip
//! put in later, a system updated from before them): see `wanted` in
//! [`STATE`]. Those downloaded are on the data disk, in
//! `<version>/<name>/` in [`STORE`]: two versions of NVIDIA's driver do
//! not fit in the system partition (saule-linux#120). They are looked
//! for there first.
//!
//! An AMD chip is given the module its ids name (radeon to the R9 290,
//! amdgpu after), with the `amd` firmware. An NVIDIA chip is given
//! nouveau or NVIDIA's own, as chosen in Settings ([`CHOICE`]):
//! automatically NVIDIA's own, but on a laptop whose screen is on another
//! chip and which NVIDIA's driver cannot power off (anything before
//! Turing), nouveau, which can. Such a chip only draws for an app that
//! asks it to, and is off the rest of the time.
//!
//! This runs before the session, which draws on the first chip that has
//! a screen: a desktop's AMD or NVIDIA card takes the screen over from
//! the firmware's framebuffer, and is waited for.
//!
//! What was done is in [`STATE`], for Settings, About and a report:
//!
//!   choice automatic|nvidia|open
//!   chip <address> <vendor:device> <driver> [nvidia=<graphics>]
//!        [graphics=<graphics>] [screen] [laptop]
//!   wanted <graphics>
//!
//! `<driver>` the module (`amdgpu`, `radeon`, `nouveau`), `nvidia` for
//! NVIDIA's own, `kernel` for one in the kernel, `none`. `nvidia=` the
//! files of NVIDIA's own driver for the chip, which Settings offers;
//! `graphics=` the files it uses, or will once they are here, which an
//! installer and an update take along; `wanted` those not here yet.

pub(crate) mod load;
mod nvidia;
mod plan;
mod wake;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{disk, log, storage};
use plan::{Choice, Driver};

/// What was done, as above.
pub const STATE: &str = "/run/saule/graphics";
/// The driver chosen for NVIDIA's chips: `automatic`, `nvidia`, `open`.
pub const CHOICE: &str = "/data/system/graphics";
/// NVIDIA's driver being started: its graphics files' name, there while
/// it starts. Found at the next start, it says the machine stopped as the
/// driver started, and the open driver is chosen in its place.
const TRYING: &str = "/data/system/graphics-trying";

/// Whether a driver crashed as it started, this start. The process that
/// loaded it died holding the kernel's lock on the chip, and the kernel's
/// shutdown of each device waits for that lock for ever: a restart or
/// power-off after such a crash skips it (`power.rs`).
pub static CRASHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const FIRMWARE: &str = "/lib/firmware";
const BUS: &str = "/sys/bus/pci/devices";
const RELEASE: &str = "/etc/saule-release";
/// The graphics files downloaded, a folder a version
/// (`../../../install/src/graphics.rs`).
const STORE: &str = "/data/system/var/lib/graphics";
/// How long the screen's chip is waited for once its driver is loaded.
const SCREEN_COMES: Duration = Duration::from_secs(15);

/// Give each chip its driver. Never fails: a chip without one stays on
/// the firmware's framebuffer, or off.
pub fn start() {
    let tree = tree();
    let chips = plan::chips(Path::new(BUS));
    let mut choice = Choice::parse(&fs::read_to_string(CHOICE).unwrap_or_default());
    let stopped = take_stopped(Path::new(TRYING));
    if let Some(name) = &stopped {
        log::warn(&format!(
            "graphics: the last start stopped as NVIDIA's driver ({name}) started: the open driver is chosen"
        ));
        let _ = fs::write(CHOICE, "open\n");
        choice = Choice::Open;
    }
    let mut state = format!("choice {}\n", choice.word());
    if let Some(name) = &stopped {
        state.push_str(&format!("stopped {name}\n"));
    }
    if !chips
        .iter()
        .any(|chip| matches!(chip.vendor, plan::AMD | plan::NVIDIA))
    {
        write_state(&state, &chips, &[]);
        return;
    }

    let modules = load::Modules::read(&tree.join("modules").join(release()));
    if modules.is_empty() {
        log::warn(&format!(
            "graphics: no kernel modules in {}",
            tree.display()
        ));
    }
    let list = fs::read_to_string(tree.join("graphics.list")).unwrap_or_default();
    let folder = |name: &str| graphics_folder(Path::new(STORE), &tree, name);
    let there = |name: &str| folder(name).join("version").is_file();
    let saved = sleep_folder();
    let mut done = load::loaded();
    let mut given = Vec::new();
    let mut wanted: Vec<String> = Vec::new();

    // The screen's chip first: its driver, loaded first, takes the first
    // DRM numbers (card0, renderD128), which programs that take the first
    // chip there is (Web's engine, Linux apps) draw on, and which a
    // laptop's second chip, off until needed, should not be.
    let mut chips = chips;
    chips.sort_by_key(|chip| !chip.screen);
    for chip in &chips {
        let laptop = !chip.screen
            && chips
                .iter()
                .any(|other| other.screen && other.address != chip.address);
        let listed = plan::listed(&list, chip);
        let module = modules.for_device(&chip.modalias);
        let planned = plan::plan(chip, module, listed.as_ref(), there, choice, laptop);
        // The graphics files it uses, or would once they are here.
        let uses = match &planned.driver {
            Driver::Kernel {
                firmware: Some(name),
                ..
            }
            | Driver::Nvidia { graphics: name } => Some(name.clone()),
            _ => planned.wanted.clone(),
        };
        if let Some(name) = planned.wanted.clone() {
            if !wanted.contains(&name) {
                wanted.push(name);
            }
        }
        let started = Instant::now();
        let result = match &planned.driver {
            Driver::Nothing => Ok(()),
            Driver::Kernel { module, firmware } => {
                match firmware {
                    Some(name) => link_firmware(&folder(name).join("firmware")),
                    None => link_firmware(&tree.join("firmware")),
                }
                modules.load(module, "", &mut done)
            }
            Driver::Nvidia { graphics: name } => {
                let off = laptop && listed.as_ref().is_some_and(|l| l.runtime_pm);
                // Awake, and its port too, when the driver looks at it: a
                // chip in D3cold fails NVIDIA's probe on kernels from 6.15.
                wake::keep_port_powered(Path::new(BUS), &chip.address);
                let _ = fs::write(Path::new(BUS).join(&chip.address).join("power/control"), "on");
                let marked = storage::mounted() && mark(Path::new(TRYING), name);
                let result = nvidia::start(&folder(name), &modules, &mut done, off, &saved);
                if marked {
                    let _ = fs::remove_file(TRYING);
                }
                if result.as_ref().is_err_and(|error| error.ends_with(load::CRASHED)) {
                    CRASHED.store(true, std::sync::atomic::Ordering::SeqCst);
                    let _ = fs::write(CHOICE, "open\n");
                    state.push_str(&format!("stopped {name}\n"));
                }
                result
            }
        };
        let driver = match (&planned.driver, &result) {
            (_, Err(error)) => {
                log::warn(&format!(
                    "graphics: {} ({}): {error}",
                    chip.address,
                    chip.id()
                ));
                "none".to_string()
            }
            (Driver::Nothing, _) if chip.driven => "kernel".to_string(),
            (Driver::Nothing, _) => "none".to_string(),
            (Driver::Kernel { module, .. }, _) => module.clone(),
            (Driver::Nvidia { .. }, _) => "nvidia".to_string(),
        };
        if result.is_ok() && !matches!(planned.driver, Driver::Nothing) {
            if laptop {
                let awake = fs::read_to_string(wake::AWAKE).unwrap_or_default();
                if wake::kept_on(&awake, &chip.id()) {
                    // It did not wake from sleep once: never let sleep.
                    let control = Path::new(BUS).join(&chip.address).join("power/control");
                    let _ = fs::write(control, "on");
                } else {
                    wake::keep_port_powered(Path::new(BUS), &chip.address);
                    power_off_when_idle(&chip.address);
                    wake::watch(Path::new(BUS), &chip.address, &chip.id());
                }
            }
            if chip.screen {
                wait_for_screen(&chip.address);
            }
            log::info(&format!(
                "graphics: {} ({}) given {driver} in {} ms",
                chip.address,
                chip.id(),
                started.elapsed().as_millis()
            ));
        }
        let mut line = format!("chip {} {} {driver}", chip.address, chip.id());
        if let Some(listed) = listed.as_ref().filter(|_| chip.vendor == plan::NVIDIA) {
            line.push_str(&format!(" nvidia={}", listed.graphics));
        }
        if let Some(name) = &uses {
            line.push_str(&format!(" graphics={name}"));
        }
        if chip.screen {
            line.push_str(" screen");
        }
        if laptop {
            line.push_str(" laptop");
        }
        given.push(line);
    }
    for name in &wanted {
        log::info(&format!(
            "graphics: {name} is wanted for this machine's chips, and not on the disk"
        ));
    }
    state.push_str(&given.join("\n"));
    write_state(&state, &[], &wanted);
}

fn write_state(head: &str, chips: &[plan::Chip], wanted: &[String]) {
    let mut text = head.trim_end().to_string();
    for chip in chips {
        let driver = if chip.driven { "kernel" } else { "none" };
        let screen = if chip.screen { " screen" } else { "" };
        text.push_str(&format!(
            "\nchip {} {} {driver}{screen}",
            chip.address,
            chip.id()
        ));
    }
    for name in wanted {
        text.push_str(&format!("\nwanted {name}"));
    }
    text.push('\n');
    let _ = fs::create_dir_all("/run/saule");
    let _ = fs::write(STATE, text);
}

/// The kernel's release (`6.18.64-saule`): the modules' folder's name.
/// Where the graphics files `name` of the version in `tree` are: those
/// downloaded to the data disk (`store`), else those beside the apps.
fn graphics_folder(store: &Path, tree: &Path, name: &str) -> PathBuf {
    let version = tree.file_name().unwrap_or_default();
    let downloaded = store.join(version).join(name);
    if downloaded.join("version").is_file() {
        downloaded
    } else {
        tree.join("graphics").join(name)
    }
}

/// The running version's folder on the disk the machine started from,
/// where its modules are (`modules/<release>/`).
pub(crate) fn tree() -> PathBuf {
    let version = fs::read_to_string(RELEASE).unwrap_or_default();
    Path::new(disk::MOUNT)
        .join("disk")
        .join(version.lines().next().unwrap_or("").trim())
}

pub(crate) fn release() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// `name` written to `file` and to the disk under it, before a driver
/// that may stop the machine is started.
fn mark(file: &Path, name: &str) -> bool {
    let written = fs::File::create(file).and_then(|mut out| {
        use std::io::Write;
        out.write_all(name.as_bytes())?;
        out.sync_all()
    });
    if let Some(folder) = file.parent() {
        let _ = fs::File::open(folder).and_then(|folder| folder.sync_all());
    }
    written.is_ok()
}

/// The graphics files' name `mark` left in `file` when the machine
/// stopped before it was taken away, taken away now.
fn take_stopped(file: &Path) -> Option<String> {
    let name = fs::read_to_string(file).ok()?;
    let _ = fs::remove_file(file);
    let name = name.trim();
    Some(if name.is_empty() { "nvidia" } else { name }.to_string())
}

/// Each folder in `firmware` linked into /lib/firmware, where the kernel
/// looks: the files stay on the disk.
pub(crate) fn link_firmware(firmware: &Path) {
    for entry in fs::read_dir(firmware).into_iter().flatten().flatten() {
        let at = Path::new(FIRMWARE).join(entry.file_name());
        if fs::symlink_metadata(&at).is_ok() {
            continue;
        }
        let _ = fs::create_dir_all(FIRMWARE);
        if let Err(error) = symlink(entry.path(), &at) {
            log::warn(&format!(
                "graphics: could not link {}: {error}",
                at.display()
            ));
        }
    }
}

/// Where NVIDIA's driver keeps the chip's memory while the machine
/// sleeps: on the data disk, else in memory.
fn sleep_folder() -> PathBuf {
    if storage::mounted() {
        let folder = PathBuf::from("/data/system/var/tmp");
        if fs::create_dir_all(&folder).is_ok() {
            return folder;
        }
    }
    PathBuf::from("/tmp")
}

/// A laptop's second chip, and the other parts of it (its sound for
/// HDMI), let the PCI bus power them off when nothing uses them.
fn power_off_when_idle(address: &str) {
    let slot = address.rsplit_once('.').map_or(address, |(slot, _)| slot);
    for entry in fs::read_dir(BUS).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(slot) {
            let _ = fs::write(entry.path().join("power/control"), "auto");
        }
    }
}

/// Wait until the chip with the screen has a DRM device (its driver has
/// taken it over from the firmware's framebuffer), for the session to
/// draw on.
fn wait_for_screen(address: &str) {
    let drm = Path::new(BUS).join(address).join("drm");
    let deadline = Instant::now() + SCREEN_COMES;
    while Instant::now() < deadline {
        let has_card = fs::read_dir(&drm)
            .into_iter()
            .flatten()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("card"));
        if has_card {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    log::warn(&format!(
        "graphics: {address} has no screen after {} s",
        SCREEN_COMES.as_secs()
    ));
}

#[cfg(test)]
mod tests {
    /// A start that stopped while NVIDIA's driver started is found at the
    /// next, once.
    #[test]
    fn a_start_stopped_by_the_driver_is_found_once() {
        let work = std::env::temp_dir().join(format!("graphics-trying-{}", std::process::id()));
        let _ = fs::create_dir_all(&work);
        let file = work.join("graphics-trying");
        assert_eq!(super::take_stopped(&file), None);
        assert!(super::mark(&file, "nvidia-580"));
        assert_eq!(super::take_stopped(&file).as_deref(), Some("nvidia-580"));
        assert_eq!(super::take_stopped(&file), None);
        let _ = fs::remove_dir_all(&work);
    }

    use super::load::Modules;
    use super::plan::{self, Chip, Choice, Driver};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Downloaded graphics files are taken from the data disk, and those
    /// beside the apps (a stick's, an older install's) otherwise.
    #[test]
    fn downloaded_graphics_files_are_found_on_the_data_disk() {
        let base = std::env::temp_dir().join(format!("saule-init-graphics-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (store, tree) = (base.join("store"), base.join("disk/2026.12.16.1127"));
        fs::create_dir_all(tree.join("graphics/amd")).unwrap();
        fs::write(tree.join("graphics/amd/version"), "amd\n").unwrap();
        fs::create_dir_all(store.join("2026.12.16.1127/nvidia-580")).unwrap();
        fs::write(store.join("2026.12.16.1127/nvidia-580/version"), "580\n").unwrap();
        // Another version's are not this one's.
        fs::create_dir_all(store.join("2026.12.15.2328/amd")).unwrap();
        fs::write(store.join("2026.12.15.2328/amd/version"), "amd\n").unwrap();
        assert_eq!(
            super::graphics_folder(&store, &tree, "nvidia-580"),
            store.join("2026.12.16.1127/nvidia-580")
        );
        assert_eq!(super::graphics_folder(&store, &tree, "amd"), tree.join("graphics/amd"));
        let _ = fs::remove_dir_all(&base);
    }

    /// The modules and list as built (`make usb-image`), if they are.
    fn built() -> Option<(Modules, String)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../build");
        let list = fs::read_to_string(root.join("graphics/base/graphics.list")).ok()?;
        let disk = fs::read_dir(root.join("usb/root/disk")).ok()?;
        let mut versions: Vec<PathBuf> = disk.flatten().map(|entry| entry.path()).collect();
        versions.sort();
        let modules = fs::read_dir(versions.last()?.join("modules")).ok()?;
        let release = modules.flatten().next()?.path();
        Some((Modules::read(&release), list))
    }

    /// Real chips, by the ids they carry, through the modules and list
    /// the build made: each gets the driver it is meant to.
    #[test]
    fn real_chips_get_their_drivers() {
        let Some((modules, list)) = built() else {
            eprintln!("not built: make usb-image first");
            return;
        };
        let check = |vendor: u16,
                     device: u16,
                     class: &str,
                     laptop: bool,
                     module: &str,
                     driver: Driver| {
            let chip = Chip {
                address: "0000:01:00.0".into(),
                vendor,
                device,
                modalias: format!(
                    "pci:v0000{vendor:04X}d0000{device:04X}sv00001028sd000006E4bc03sc{class}i00"
                ),
                screen: !laptop,
                driven: false,
            };
            let named = modules.for_device(&chip.modalias);
            assert_eq!(named.as_deref(), Some(module), "{}", chip.id());
            let listed = plan::listed(&list, &chip);
            let planned = plan::plan(
                &chip,
                named,
                listed.as_ref(),
                |_| true,
                Choice::Automatic,
                laptop,
            );
            assert_eq!(planned.driver, driver, "{}", chip.id());
        };
        let kernel = |module: &str, firmware: Option<&str>| Driver::Kernel {
            module: module.into(),
            firmware: firmware.map(String::from),
        };
        let own = |graphics: &str| Driver::Nvidia {
            graphics: graphics.into(),
        };
        // AMD, 2007 on: the HD 2900 and HD 4850 on radeon, the HD 7970
        // and R9 290 on radeon too (amdgpu leaves those), the RX 580,
        // RX 6800 and a Ryzen laptop's chip on amdgpu.
        for (device, module) in [
            (0x9400, "radeon"),
            (0x9442, "radeon"),
            (0x6798, "radeon"),
            (0x67B1, "radeon"),
            (0x67DF, "amdgpu"),
            (0x73BF, "amdgpu"),
            (0x15D8, "amdgpu"),
        ] {
            check(
                plan::AMD,
                device,
                "00",
                false,
                module,
                kernel(module, Some("amd")),
            );
        }
        // NVIDIA: the Inspiron's GTX 960M on nouveau, off until needed;
        // the same chip in a desktop, a GTX 1060 and a GTX 970 on the 580
        // branch; Turing and after on the newest, laptops too; a GTX 680
        // (Kepler), which NVIDIA's drivers have let go, on nouveau.
        check(
            plan::NVIDIA,
            0x139B,
            "02",
            true,
            "nouveau",
            kernel("nouveau", None),
        );
        check(
            plan::NVIDIA,
            0x139B,
            "00",
            false,
            "nouveau",
            own("nvidia-580"),
        );
        check(
            plan::NVIDIA,
            0x1C03,
            "00",
            false,
            "nouveau",
            own("nvidia-580"),
        );
        check(
            plan::NVIDIA,
            0x13C2,
            "00",
            false,
            "nouveau",
            own("nvidia-580"),
        );
        check(
            plan::NVIDIA,
            0x1F11,
            "02",
            true,
            "nouveau",
            own("nvidia-620"),
        );
        check(
            plan::NVIDIA,
            0x2503,
            "00",
            false,
            "nouveau",
            own("nvidia-620"),
        );
        check(
            plan::NVIDIA,
            0x2684,
            "00",
            false,
            "nouveau",
            own("nvidia-620"),
        );
        check(
            plan::NVIDIA,
            0x1180,
            "00",
            false,
            "nouveau",
            kernel("nouveau", None),
        );
    }
}

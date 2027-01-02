//! saule-init — PID 1 of Saule Linux.
//!
//! The kernel runs `/init` from the initramfs as the first process. Its jobs:
//!
//! 0. move the system out of rootfs into a tmpfs of its own, and start
//!    again from there (`rootfs.rs`): sandboxes need a root they may
//!    leave;
//! 1. mount the kernel's file systems (`/proc`, `/sys`, `/dev`, …);
//! 2. give the machine its name and print the banner, and mount the data
//!    disk at `/data`, where what the session saves is kept across a
//!    reboot (`storage.rs`), and with it the name and time zone the person
//!    chose for the machine (`system.rs`);
//!    The programs installed since are laid over the system's own from it
//!    (`software.rs`).
//! 3. mount, read only, the file system the machine started from, for the
//!    apps it keeps there and not in memory (`disk.rs`);
//! 4. start the **session** — `/bin/session`, a Saule program built with
//!    `saule build` — as the unprivileged `display` account, with the screen
//!    and input devices handed to it (`seat.rs`), and keep it going;
//!    and beside it the programs that do what it may ask for but not do
//!    itself (`services.rs`), and the apps it asks for, which run as the
//!    person's account and not its own (`launcher.rs`, `person.rs`);
//! 5. reap every orphaned process (PID 1 inherits them all);
//! 6. power off or reboot cleanly when asked.
//!
//! PID 1 must never exit: the kernel panics when it does. Every error here is
//! logged and survived.
//!
//! Kernel command line options (see `cmdline.rs`):
//!
//!   saule.session=PATH      the executable to run as the session
//!   saule.user=NAME         the account it runs as (default: display;
//!                           `root` only when asked for)
//!   saule.on_exit=shell     what to do when the session returns:
//!                           poweroff | reboot | restart | shell
//!                           (default: shell when /bin/sh exists, else poweroff)
//!   saule.installer=1       started from the stick: the session is the
//!                           installer, as root, and no disk is mounted

mod account;
mod apart;
mod children;
mod cmdline;
mod console;
mod disk;
mod failure;
mod failure_page;
mod firmware;
mod gate;
mod bridge_line;
mod broadcom;
mod camera;
mod graphics;
mod groups;
mod hosts;
mod installer;
mod launcher;
mod log;
mod loopback;
mod machine_id;
mod mounts;
mod older;
mod output;
mod person;
mod power;
mod rootfs;
mod seat;
mod services;
mod session;
mod software;
mod standing;
mod start_screen;
mod storage;
mod swap;
mod system;
mod zone;

use cmdline::Cmdline;
use start_screen::Step;

fn main() {
    // A second copy of init, asked what a time zone is: see `zone.rs`.
    let args: Vec<String> = std::env::args().collect();
    if let [_, mode, name, at] = args.as_slice() {
        if mode == "zone" {
            zone::answer(name, at);
        }
        if mode == "module" {
            graphics::load::answer(std::path::Path::new(name), at);
        }
    }

    if std::process::id() != 1 {
        eprintln!("saule-init: this is the system's first process and must run as PID 1");
        std::process::exit(1);
    }

    // Out of rootfs first, where a sandbox's pivot_root cannot work: see
    // `rootfs.rs`. Init starts again there, and comes on from here.
    let moved = rootfs::leave();

    mounts::mount_system();
    quiet_console();
    console::attach();
    start_screen::step(Step::Init);
    let keys = start_screen::watch();
    power::install_signal_handlers();
    // Before the devices it holds are anybody's (`gate.rs`).
    gate::start();
    seat::start();
    standing::disk_order(std::path::Path::new("/sys/block"));
    // What firmware no driver here has a device for: deleted once the
    // devices are found (`firmware.rs`).
    firmware::let_go_of_unused();

    let mut cmdline = Cmdline::read();
    set_hostname();
    loopback::up();
    log::banner();
    failure::say_panics();
    if let Some(said) = moved {
        if said.starts_with("root: ") && said.contains(" moved into ") {
            log::info(&said);
        } else {
            log::warn(&said);
        }
    }
    // From the stick, the disks are the installer's to decide about: a
    // blank one is not made a data disk behind its back.
    if cmdline.installer {
        installer::prepare();
        machine_id::place(false);
        hosts::write(&system::host());
    } else {
        storage::mount_data();
        // Before anything in it is read, swapped to or laid over /usr.
        system::own_folder();
        machine_id::place(storage::mounted());
        // After the data disk, which may hold the person's own.
        hosts::write(&system::host());
        // Frame times and profiles for a report, where the data disk says
        // so (`cmdline::DIAGNOSE`).
        if cmdline.diagnose(std::path::Path::new(cmdline::DIAGNOSE)) {
            log::info("diagnostics: frame times and profiles on (/data/system/diagnose)");
        }
        // What was installed after the system was, over its own programs.
        if storage::mounted() {
            software::attach();
        }
    }
    start_screen::step(Step::Data);
    // /var/tmp, for Flatpak and the rest, before anything starts that
    // could want it.
    let data = (!cmdline.installer && storage::mounted()).then(|| std::path::Path::new(software::ROOT));
    software::place_var_tmp(data, std::path::Path::new("/var"));
    if !cmdline.installer {
        system::start();
    }
    // Room beyond the memory there is: in memory compressed, and on the
    // data disk where there is one (`swap.rs`).
    swap::start();
    // The window manager's memory, kept from being swapped out under an
    // app's weight (`groups.rs`).
    groups::start();
    // And where the apps' are made, each its own (`apart.rs`).
    apart::start();
    gate::folder();
    // The apps, which a stick and an installed system keep on the disk
    // and not in memory.
    disk::attach(cmdline.installer);
    start_screen::step(Step::Apps);
    // A PC's AMD and NVIDIA chips, their drivers read from the disk, before
    // the session draws on the screen (`graphics/`).
    graphics::start();
    start_screen::step(Step::Graphics);
    // Broadcom's own Wi-Fi driver, for the chips no open one runs (a Mac's
    // BCM4331, BCM4360): from the same disk (`broadcom.rs`).
    broadcom::start();
    // A camera's driver, for a computer with one: from there too.
    camera::start();
    // Then what was installed since: anything waiting installed, and its
    // commands linked in after the system's own.
    if !cmdline.installer && storage::mounted() {
        software::settle();
    }
    // Started from the stick: its own tools, read from it.
    if cmdline.installer {
        software::attach_medium();
    }
    // The person's account is called after whoever the machine is for,
    // before anything looks it up by name; and a home it once shared with
    // the session's account is made its own.
    let person = if cmdline.installer {
        person::ACCOUNT.to_string()
    } else {
        person::adopt(person::ACCOUNT)
    };
    if let (Some(person), Some(session)) = (
        account::Account::find(&person),
        account::Account::find(cmdline::USER),
    ) {
        person::settle(&person, &session);
        // And the settings the person's home starts with.
        if !cmdline.installer && storage::mounted() {
            let home = person::home_of(&person, Some(session.gid));
            software::seed_home(&person, &home);
            person::live_on_disk(&person, &home);
            older::cover(&home, person.uid, person.gid);
        }
    }

    // From the stick the session is the installer's, as root; what is
    // tried from there afterwards is the ordinary account's.
    let account = if cmdline.installer {
        cmdline::USER
    } else {
        cmdline.user.as_str()
    };
    services::start(account, &person);
    launcher::start(&person, &cmdline.env);

    drop(keys);
    session::supervise(&cmdline);
}

/// A system installed by an older stick starts with `quiet` alone, which
/// still shows the kernel's errors on the screen as the machine starts.
/// From here on only what is critical is, as `loglevel=3` would have it;
/// what the kernel says is in a report all the same. A `loglevel` the boot
/// entry gives is left as it is.
fn quiet_console() {
    let options = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
    let words: Vec<&str> = options.split_whitespace().collect();
    if words.contains(&"quiet") && !words.iter().any(|w| w.starts_with("loglevel=")) {
        let _ = std::fs::write("/proc/sys/kernel/printk", "3");
    }
}

/// Name the machine until somebody names it: after what it is, as its
/// maker's firmware says (an "Inspiron 7559" is `Inspiron-7559`), so that
/// the first-start setup offers the computer's own name to keep or change.
/// A machine whose firmware says nothing of use is called what
/// `/etc/hostname` says; without that the kernel's default stays.
fn set_hostname() {
    let name = system::model_name().or_else(|| {
        let name = std::fs::read_to_string("/etc/hostname").ok()?;
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    });
    let Some(name) = name else {
        return;
    };

    // SAFETY: the pointer and length describe `name`, which outlives the call.
    let result = unsafe { libc::sethostname(name.as_ptr().cast(), name.len()) };
    if result != 0 {
        log::warn(&format!(
            "could not set the hostname: {}",
            std::io::Error::last_os_error()
        ));
    }
}

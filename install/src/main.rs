//! saule-install — puts Saule Linux on a disk.
//!
//! The installer's window is a Saule program; this is what it runs to
//! look at the machine's disks and to write to one. It is also what the
//! build machine makes a USB stick's image with, so the disk a stick
//! boots from and the disk it installs are laid out by the same code.
//!
//!   saule-install disks
//!       every disk, one per line, tab-separated:
//!       name, bytes, `internal` or `usb`, what is on it, model
//!
//!   saule-install install DISK [--keep-data] [--newest] [--answers FILE] [--from FOLDER]
//!       erase DISK (`sda`) and install onto it; see `target.rs` for what
//!       it prints. Needs root.
//!
//!   saule-install image OUT ROOT --efi IMAGE [--megabytes N]
//!       make the image OUT of a stick holding the folder ROOT, with the
//!       file system IMAGE as its partition for UEFI. Needs only `mke2fs`.
//!
//!   saule-install update FILE
//!       replace the installed system with the one in the update FILE, if
//!       it is signed with the key this was built with (`update.rs`).
//!       `update-version FILE` checks one and prints its version.
//!
//!   saule-install tidy
//!       take away what a write cut short left on the system partition,
//!       the versions neither running nor next, and other versions'
//!       downloaded graphics files (saule-system, at each start)
//!   saule-install bundle OUT ROOT --key KEY --version VERSION
//!       make the update file OUT from the folder ROOT, laid out as the
//!       stick is, signed with the private key in KEY. `keygen PRIVATE
//!       PUBLIC` makes a key.
//!
//!   saule-install live-drivers
//!       unpack the graphics driver pack this machine's chip needs over
//!       the running system, from the stick. Init runs it before the
//!       installer starts. Needs root.
//!
//!   saule-install config OPTIONS [OVERLAY...]
//!       GRUB's configuration for a kernel started with OPTIONS and these
//!       archives unpacked over the initramfs: what the build machine
//!       writes on a stick.
//!
//!   saule-install driver
//!       the graphics driver pack this machine's chip needs, going by
//!       the list given on standard input.

mod answers;
mod beside;
mod checked;
mod cpio;
mod disks;
mod drivers;
mod efi;
mod fuse;
mod gpt;
mod grub;
mod held;
mod image;
mod layout;
mod menu;
mod newest;
mod repair;
mod shrink;
mod sys;
mod table;
mod target;
mod graphics;
mod update;

use std::io::Read;
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();

    let result = match words.as_slice() {
        ["disks"] => {
            for disk in disks::all() {
                println!("{}", disk.line());
            }
            Ok(())
        }
        ["install", disk, options @ ..] => install(disk, options),
        ["room", disk] => room(disk),
        ["about", disk] => repair::about(disk),
        ["repair", disk] => repair::repair(disk, None),
        ["repair", disk, "--from", folder] => repair::repair(disk, Some(Path::new(folder))),
        ["password", disk, "--answers", file] => {
            answers::Answers::take(Path::new(file)).and_then(|answers| repair::password(disk, &answers))
        }
        ["remove", disk] => target::remove(disk),
        ["image", out, root, options @ ..] => image(out, root, options),
        ["update", file] => sys::alone().and_then(|_alone| update::apply(Path::new(file))),
        ["tidy"] => sys::alone().and_then(|_alone| update::tidy()),
        ["menu"] => sys::alone().and_then(|_alone| menu::run()),
        ["update-version", file] => update::version_of(Path::new(file)).map(|v| println!("{v}")),
        ["bundle", out, root, "--key", key, "--version", version] => {
            update::bundle(Path::new(out), Path::new(root), Path::new(key), version, None)
        }
        ["bundle", out, root, "--key", key, "--version", version, "--packages", packages] => {
            update::bundle(Path::new(out), Path::new(root), Path::new(key), version, Some(Path::new(packages)))
        }
        ["graphics", file] => graphics::apply(Path::new(file)),
        ["graphics-wanted", version] => {
            for name in graphics::wanted(version) {
                println!("{name}");
            }
            Ok(())
        }
        ["graphics-bundle", out, folder, "--name", name, "--key", key, "--version", version] => {
            graphics::bundle(Path::new(out), Path::new(folder), name, Path::new(key), version)
        }
        ["keygen", private, public] => update::keygen(Path::new(private), Path::new(public)),
        ["live-drivers"] => target::live_drivers(),
        ["config", options, overlays @ ..] => {
            let overlays: Vec<String> = overlays.iter().map(|o| o.to_string()).collect();
            print!("{}", grub::config(options, &overlays));
            Ok(())
        }
        ["driver"] => {
            let mut list = String::new();
            let _ = std::io::stdin().read_to_string(&mut list);
            match drivers::pack_for(&list, &drivers::chips(), |_| true) {
                Some(pack) => println!("{pack}"),
                None => println!("none"),
            }
            Ok(())
        }
        _ => {
            eprintln!("usage: saule-install disks");
            eprintln!(
                "       saule-install install DISK [--keep-data | --beside BYTES] [--newest] [--answers FILE] [--from FOLDER]"
            );
            eprintln!("       saule-install room DISK");
            eprintln!("       saule-install about DISK");
            eprintln!("       saule-install repair DISK [--from FOLDER]");
            eprintln!("       saule-install password DISK --answers FILE");
            eprintln!("       saule-install remove DISK");
            eprintln!("       saule-install image OUT ROOT --efi IMAGE [--megabytes N]");
            eprintln!("       saule-install update FILE");
            eprintln!("       saule-install tidy");
            eprintln!("       saule-install menu");
            eprintln!("       saule-install bundle OUT ROOT --key KEY --version VERSION");
            eprintln!("       saule-install graphics FILE");
            eprintln!("       saule-install graphics-wanted VERSION");
            eprintln!("       saule-install graphics-bundle OUT FOLDER --name NAME --key KEY --version VERSION");
            eprintln!("       saule-install keygen PRIVATE PUBLIC");
            eprintln!("       saule-install live-drivers");
            eprintln!("       saule-install config OPTIONS [OVERLAY...]");
            eprintln!("       saule-install driver < drivers.list");
            return ExitCode::from(2);
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// How much of a disk Saule Linux can have beside what is on it.
fn room(name: &str) -> std::io::Result<()> {
    let disk = target::chosen(name)?;
    let mut whole = std::fs::File::options().read(true).write(true).open(&disk.device)?;
    let room = beside::room(&mut whole, disk.sectors, efi::uefi())?;
    println!("{}", room.line());
    Ok(())
}

fn install(disk: &str, options: &[&str]) -> std::io::Result<()> {
    let mut request = target::Request {
        disk,
        way: target::Way::Erase,
        from: None,
        answers: answers::Answers::default(),
        newest: false,
    };
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        match *option {
            "--keep-data" => request.way = target::Way::Keep,
            "--beside" => match rest.next().and_then(|bytes| bytes.parse().ok()) {
                Some(bytes) => request.way = target::Way::Beside(bytes),
                None => return Err(std::io::Error::other("--beside needs a number of bytes")),
            },
            "--newest" => request.newest = true,
            "--answers" => match rest.next() {
                Some(file) => request.answers = answers::Answers::take(Path::new(file))?,
                None => return Err(std::io::Error::other("--answers needs a file")),
            },
            "--from" => match rest.next() {
                Some(folder) => request.from = Some(Path::new(folder)),
                None => return Err(std::io::Error::other("--from needs a folder")),
            },
            other => return Err(std::io::Error::other(format!("unknown option {other}"))),
        }
    }
    target::install(&request)
}

fn image(out: &str, root: &str, options: &[&str]) -> std::io::Result<()> {
    let mut megabytes = None;
    let mut efi = None;
    let mut rest = options.iter();
    while let Some(option) = rest.next() {
        match (*option, rest.next()) {
            ("--megabytes", Some(count)) => {
                megabytes = Some(
                    count
                        .parse()
                        .map_err(|_| std::io::Error::other("--megabytes needs a number"))?,
                );
            }
            ("--efi", Some(file)) => efi = Some(Path::new(file)),
            (other, _) => {
                return Err(std::io::Error::other(format!(
                    "unknown option {other}, or nothing after it"
                )));
            }
        }
    }
    let Some(efi) = efi else {
        return Err(std::io::Error::other("--efi IMAGE is needed"));
    };
    let bytes = image::make(Path::new(out), Path::new(root), efi, megabytes)?;
    println!("image: {out} ({} MB)", bytes >> 20);
    Ok(())
}

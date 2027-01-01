//! The start menu's part of the person's password: GRUB asks for it before
//! an entry can be changed (`../install/src/menu.rs`), and what it checks
//! against can only be made while the password is known: as it is typed
//! right, or set. Kept in `/data/account/start`, beside the password's own
//! line, which it names; `saule-install menu` puts it where GRUB reads it.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const TOOL: &str = "/sbin/saule-install";

/// `password` is the person's ("" for none from now on), whose folder is
/// `folder`. The work, a second of a slow processor's, is done apart; there
/// is none where what is kept goes with the password already.
pub fn tell(folder: &Path, password: &str) {
    let kept = fs::read_to_string(folder.join("password")).unwrap_or_default();
    let line = fs::read_to_string(folder.join("start")).unwrap_or_default();
    if kept.trim().is_empty() {
        if line.is_empty() {
            return;
        }
        let _ = fs::remove_file(folder.join("start"));
        std::thread::spawn(settle);
        return;
    }
    if saule_password::menus(&kept, &line).is_some() {
        return;
    }
    let (folder, password) = (folder.to_path_buf(), password.to_string());
    std::thread::spawn(move || {
        match saule_password::for_menu(&kept, &password).and_then(|line| keep(&folder, &line)) {
            Ok(()) => settle(),
            Err(error) => eprintln!("saule-system: the start menu's password is not kept: {error}"),
        }
    });
}

fn keep(folder: &Path, line: &str) -> std::io::Result<()> {
    let part = folder.join(".start.part");
    let _ = fs::remove_file(&part);
    let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
    file.write_all(format!("{line}\n").as_bytes())?;
    file.sync_all()?;
    fs::rename(&part, folder.join("start"))
}

/// The start menu brought up to date, where it isn't.
pub fn settle() {
    match Command::new(TOOL).arg("menu").stdin(Stdio::null()).output() {
        Ok(output) => {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                eprintln!("saule-system: {line}");
            }
            for line in String::from_utf8_lossy(&output.stderr).lines() {
                eprintln!("saule-system: start menu: {line}");
            }
        }
        Err(error) => eprintln!("saule-system: start menu: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_the_person_s_alone_and_goes_with_the_password() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("saule-start-menu-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let kept = saule_password::keep_with("one", b"0123456789abcdef", 10);
        keep(&folder, &saule_password::for_menu(&kept, "one").unwrap()).unwrap();
        let line = fs::read_to_string(folder.join("start")).unwrap();
        assert!(saule_password::menus(&kept, &line).is_some());
        let mode = fs::metadata(folder.join("start")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::remove_dir_all(&folder).unwrap();
    }
}

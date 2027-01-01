//! `/etc/machine-id`: the number a machine is known by to its own programs.
//! D-Bus, GLib and Chromium read it (Chrome, VS Code and Electron's apps
//! tie what they keep to it), and complain or do without where there is
//! none. Made once, at random, and kept on the data disk; started from the
//! stick, there is one for as long as it runs.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::log;

const AT: &str = "/etc/machine-id";
const KEPT: &str = "/data/system/etc/machine-id";

/// Put the machine's number in its place: before what is in
/// `/data/system/etc` is linked into `/etc`, so that it is a file there,
/// which a sandbox can take into itself.
pub fn place(installed: bool) {
    if let Err(error) = place_at(Path::new(AT), installed.then(|| Path::new(KEPT))) {
        log::warn(&format!("could not write {AT}: {error}"));
    }
}

fn place_at(at: &Path, kept: Option<&Path>) -> io::Result<()> {
    let known = kept.and_then(|kept| fs::read_to_string(kept).ok()).filter(|id| is_id(id.trim()));
    let id = match known {
        Some(id) => id.trim().to_string(),
        None => {
            let id = fs::read_to_string("/proc/sys/kernel/random/uuid")?.trim().replace('-', "");
            if let Some(kept) = kept {
                if let Some(folder) = kept.parent() {
                    fs::create_dir_all(folder)?;
                }
                write(kept, &id)?;
            }
            id
        }
    };
    write(at, &id)
}

fn write(at: &Path, id: &str) -> io::Result<()> {
    let _ = fs::remove_file(at);
    fs::write(at, format!("{id}\n"))?;
    fs::set_permissions(at, fs::Permissions::from_mode(0o444))
}

fn is_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_keeps_its_number() {
        let base = std::env::temp_dir().join(format!("saule-machine-id-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let (at, kept) = (base.join("machine-id"), base.join("data/etc/machine-id"));
        place_at(&at, Some(&kept)).unwrap();
        let first = fs::read_to_string(&at).unwrap();
        assert!(is_id(first.trim()), "{first}");
        fs::remove_file(&at).unwrap();
        place_at(&at, Some(&kept)).unwrap();
        assert_eq!(fs::read_to_string(&at).unwrap(), first);
        // One that is no number (a file cut short) is made again; a stick
        // has one of its own.
        fs::remove_file(&kept).unwrap();
        fs::write(&kept, "").unwrap();
        place_at(&at, Some(&kept)).unwrap();
        assert!(is_id(fs::read_to_string(&at).unwrap().trim()));
        place_at(&at, None).unwrap();
        assert!(is_id(fs::read_to_string(&at).unwrap().trim()));
        let _ = fs::remove_dir_all(&base);
    }
}

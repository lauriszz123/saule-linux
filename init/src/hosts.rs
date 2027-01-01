//! `/etc/hosts`: this computer's own names. Without it a program that asks
//! for the computer by its name (Java's `InetAddress.getLocalHost`, X11,
//! servers that listen at it) is told there is no such computer, and
//! `localhost` is asked of the network's name server.
//!
//! Written as the machine starts and again when it is given another name.
//! One of the person's own, kept in `/data/system/etc`, is used instead,
//! and never written to.

use std::fs;
use std::io;
use std::path::Path;

use crate::log;

const AT: &str = "/etc/hosts";
const KEPT: &str = "/data/system/etc/hosts";

/// The machine is called `name` now.
pub fn write(name: &str) {
    if let Err(error) = write_at(Path::new(AT), Path::new(KEPT), name) {
        log::warn(&format!("could not write {AT}: {error}"));
    }
}

fn write_at(at: &Path, kept: &Path, name: &str) -> io::Result<()> {
    // One kept is linked here (`software.rs`), where nothing is yet.
    if kept.exists() {
        return Ok(());
    }
    // Lines a program has added since the start stay.
    let text = fs::read_to_string(at).unwrap_or_default();
    fs::write(at, naming(&text, name))
}

/// `text` with the line of the computer's own name saying `name`. The
/// address is Debian's for it: not 127.0.0.1, which is to be `localhost`
/// when asked the other way round.
fn naming(text: &str, name: &str) -> String {
    const OWN: &str = "127.0.1.1";
    let own = if name == "localhost" { String::new() } else { format!("{OWN}\t{name}\n") };
    if text.trim().is_empty() {
        return format!("127.0.0.1\tlocalhost\n{own}::1\tlocalhost ip6-localhost ip6-loopback\n");
    }
    let rest: String = text
        .lines()
        .filter(|line| line.split_whitespace().next() != Some(OWN))
        .map(|line| format!("{line}\n"))
        .collect();
    rest + &own
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_knows_itself_by_the_name_it_has_now() {
        let base = std::env::temp_dir().join(format!("saule-hosts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let (at, kept) = (base.join("hosts"), base.join("kept"));
        let names = |at: &Path| fs::read_to_string(at).unwrap();

        write_at(&at, &kept, "Inspiron-7559").unwrap();
        assert!(names(&at).starts_with("127.0.0.1\tlocalhost\n"));
        assert!(names(&at).contains("127.0.1.1\tInspiron-7559\n"));

        // Given another name, with a line somebody has added meanwhile.
        fs::write(&at, names(&at) + "10.0.0.5 nas\n").unwrap();
        write_at(&at, &kept, "kitchen").unwrap();
        assert!(names(&at).contains("127.0.1.1\tkitchen\n") && !names(&at).contains("Inspiron"));
        assert!(names(&at).contains("10.0.0.5 nas\n") && names(&at).contains("::1\tlocalhost"));

        // The person's own file is theirs.
        let own = base.join("own");
        fs::write(&kept, "127.0.0.1 mine\n").unwrap();
        write_at(&own, &kept, "kitchen").unwrap();
        assert!(!own.exists());
        assert_eq!(names(&kept), "127.0.0.1 mine\n");
        let _ = fs::remove_dir_all(&base);
    }
}

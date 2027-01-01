//! Web's engine in "Try It First" (saule-linux#167). The stick carries it as
//! a package (`packages/`), which an installed system has on its disk
//! (`tools.rs`); started from the stick there is no disk, and Web said it
//! was being installed for as long as it was open.
//!
//! It is installed in memory, once Web is first opened (init's launcher
//! asks), where there is room for it and for the pages: the engine from the
//! stick, and the libraries it needs from Ubuntu's archive. How it goes is
//! said as the tools' is, in `tools`, with two states more:
//!
//!   unavailable   not enough memory: Web needs the system installed
//!   offline       no network yet: tried again every [`RETRY`]

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::tools::{background, run, say, FOR_WEB, PKG};

/// What the stick carries, read from it.
const PACKAGES: &str = "/run/saule/disk/packages";
const NAME: &str = "saule-webkit";
const LIBRARY: &str = "/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so";

/// What is to be free for it, in kB: the engine and the 400 packages it
/// needs take 1 GB unpacked in memory (measured), and pages the rest.
const ROOM: u64 = 1_800_000;

const RETRY: Duration = Duration::from_secs(15);

static ASKED: AtomicBool = AtomicBool::new(false);

/// Web was opened with no disk for it to be installed on: its engine
/// installed here, once.
pub fn wanted() {
    if Path::new(LIBRARY).exists() || ASKED.swap(true, Ordering::Relaxed) {
        return;
    }
    FOR_WEB.store(true, Ordering::Relaxed);
    let index = fs::read_to_string(Path::new(PACKAGES).join("index")).unwrap_or_default();
    let info = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let Some(needs) = needs(&index).filter(|_| free(&info) >= ROOM) else {
        say("unavailable", 0, 0, NAME);
        return;
    };
    std::thread::spawn(move || {
        say("installing", 0, 0, NAME);
        while !install(&needs) {
            say("offline", 0, 0, NAME);
            std::thread::sleep(RETRY);
        }
        say("done", 1, 1, NAME);
    });
}

fn install(needs: &[String]) -> bool {
    let updated = background(PKG).arg("update").stdout(Stdio::null()).stderr(Stdio::null()).status();
    if !updated.is_ok_and(|status| status.success()) {
        return false;
    }
    let mut libraries = background(PKG);
    libraries.args(["install", "-y"]).args(needs);
    let mut engine = background(PKG);
    engine.args(["install", "-y", "--from", PACKAGES, NAME]);
    run(libraries) && run(engine)
}

/// What the engine needs, by the stick's index: of each choice the first.
/// None where the stick has no engine.
fn needs(index: &str) -> Option<Vec<String>> {
    let line = index.lines().find(|line| line.split('\t').next() == Some(NAME))?;
    let needs = line.split('\t').nth(2)?;
    Some(needs.split(',').filter_map(|one| one.split(['|', ' ']).next()).filter(|one| !one.is_empty()).map(String::from).collect())
}

/// The memory that can be had, in kB, by `/proc/meminfo`.
fn free(info: &str) -> u64 {
    let line = info.lines().find_map(|line| line.strip_prefix("MemAvailable:"));
    line.and_then(|line| line.split_whitespace().next()).and_then(|n| n.parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_s_needs_are_read_from_the_stick_s_index() {
        let index = "git\t2.51\tlibc6\nsaule-webkit\t2.54.4\tbubblewrap,libgl1|libgl2,libc6\t\tpool/x.deb\t1a\t40\t139\tweb\t0\tWPE\n";
        assert_eq!(needs(index).unwrap(), ["bubblewrap", "libgl1", "libc6"]);
        assert_eq!(needs("git\t2.51\tlibc6\n"), None);
        assert_eq!(free("MemTotal: 2000 kB\nMemAvailable:    1700123 kB\n"), 1_700_123);
    }
}

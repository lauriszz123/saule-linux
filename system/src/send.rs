//! System reports sent over the internet, for reading where the system
//! is made: each report (`report.rs`) is pushed to a private repository,
//! as a branch of its own (`reports/MACHINE/MOMENT`, the report its one
//! file), with git over SSH.
//!
//! The key that may write there (a deploy key of that repository alone)
//! is never in an update, which is public: it comes once, on a USB drive,
//! as `saule-report.key` at the drive's top, and is taken onto the data
//! disk (`/data/system/report.key`, root's alone) the next time a report
//! is made. Without it, reports go to drives only, as before.
//!
//! GitHub is known by its published host key ([`GITHUB`]): a server that
//! answers in its name without it is not sent anything.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const KEY: &str = "/data/system/report.key";
const KNOWN: &str = "/data/system/report-known-hosts";
const SENDING: &str = "/data/system/var/cache/report-send";
const MEDIA: &str = "/run/media";
/// The key's name on a drive.
const ON_DRIVE: &str = "saule-report.key";
const REPOSITORY: &str = "git@github.com:lauriszz123/saule-reports.git";
/// GitHub's SSH host key, as https://api.github.com/meta publishes it.
const GITHUB: &str =
    "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// The key to send with: the one on the data disk, or one on a drive,
/// taken onto it first. None: reports are not sent.
pub fn key() -> Option<PathBuf> {
    let kept = Path::new(KEY);
    if let Ok(entries) = fs::read_dir(MEDIA) {
        for entry in entries.flatten() {
            let found = entry.path().join(ON_DRIVE);
            let Ok(text) = fs::read(&found) else { continue };
            if !looks_like_key(&text) || fs::read(kept).is_ok_and(|old| old == text) {
                continue;
            }
            let part = kept.with_extension("part");
            if fs::write(&part, &text).is_ok() {
                let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o600));
                let _ = fs::rename(&part, kept);
            }
        }
    }
    kept.is_file().then(|| kept.to_path_buf())
}

fn looks_like_key(text: &[u8]) -> bool {
    String::from_utf8_lossy(text).trim_start().starts_with("-----BEGIN OPENSSH PRIVATE KEY-----")
}

/// The branch a report goes to: `reports/MACHINE/MOMENT`, both made safe
/// for a branch's name.
pub fn branch(machine: &str, moment: &str) -> String {
    let safe = |s: &str| -> String {
        let cleaned: String = s
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        let cleaned = cleaned.trim_matches('-').to_string();
        if cleaned.is_empty() { "unknown".to_string() } else { cleaned }
    };
    format!("reports/{}/{}", safe(machine), safe(moment))
}

fn machine() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn tool(name: &str) -> String {
    for dir in PATH.split(':') {
        let path = format!("{dir}/{name}");
        if Path::new(&path).is_file() {
            return path;
        }
    }
    name.to_string()
}

/// Send the report `text`, called `name`, made at `moment`: Ok, or why
/// not, shortly.
pub fn send(key: &Path, name: &str, moment: &str, text: &str) -> Result<(), String> {
    let work = Path::new(SENDING).join(moment);
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|_| "No room on the disk.".to_string())?;
    let result = push(key, &work, name, moment, text);
    let _ = fs::remove_dir_all(&work);
    result
}

fn push(key: &Path, work: &Path, name: &str, moment: &str, text: &str) -> Result<(), String> {
    fs::write(KNOWN, format!("{GITHUB}\n")).map_err(|_| "No room on the disk.".to_string())?;
    fs::write(work.join(name), text).map_err(|_| "No room on the disk.".to_string())?;
    let git = tool("git");
    let ssh = format!(
        "{} -i {} -o IdentitiesOnly=yes -o UserKnownHostsFile={KNOWN} -o StrictHostKeyChecking=yes -o ConnectTimeout=20 -o BatchMode=yes",
        tool("ssh"),
        key.display()
    );
    let branch = branch(&machine(), moment);
    let run = |args: &[&str]| -> Result<(), String> {
        let status = Command::new(&git)
            .args(args)
            .current_dir(work)
            .env("PATH", PATH)
            .env("HOME", work)
            .env("GIT_SSH_COMMAND", &ssh)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| "The command-line tools are not installed.".to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("git {} failed.", args[0]))
        }
    };
    run(&["init", "-q"])?;
    run(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])?;
    run(&["add", name])?;
    run(&[
        "-c",
        "user.name=Saule Linux",
        "-c",
        "user.email=reports@saule-linux.invalid",
        "commit",
        "-q",
        "-m",
        name,
    ])
    .map_err(|_| "The report could not be prepared.".to_string())?;
    run(&["push", "-q", REPOSITORY, &format!("HEAD:refs/heads/{branch}")])
        .map_err(|_| "Unable to send. Check the internet connection.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_s_branch_is_named_for_the_machine_and_the_moment() {
        assert_eq!(
            branch("Iconia-W1-810", "2026-12-14-223357"),
            "reports/Iconia-W1-810/2026-12-14-223357"
        );
        assert_eq!(branch("a b/../c", "x:y"), "reports/a-b----c/x-y");
        assert_eq!(branch("", ""), "reports/unknown/unknown");
    }

    #[test]
    fn only_a_private_key_is_taken_from_a_drive() {
        assert!(looks_like_key(b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n"));
        assert!(!looks_like_key(b"ssh-ed25519 AAAA public"));
        assert!(!looks_like_key(b""));
    }
}

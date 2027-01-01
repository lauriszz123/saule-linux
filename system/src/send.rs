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
//!
//! The repository cleans itself: each time a machine sends a report, it
//! deletes its own that are older than [`KEEP_DAYS`] days, keeping its
//! newest [`KEEP_NEWEST`] whatever their age ([`stale`]).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const KEY: &str = "/data/system/report.key";
const KNOWN: &str = "/data/system/report-known-hosts";
const SENDING: &str = "/data/system/var/cache/report-send";
/// What git said the last time a report could not be sent, for the next
/// report to carry (`report.rs`): "check the internet connection" is all
/// the screen says, and it is not always the reason.
pub const FAILED: &str = "/data/system/var/cache/report-send-failed";
const MEDIA: &str = "/run/media";
/// The key's name on a drive.
const ON_DRIVE: &str = "saule-report.key";
const REPOSITORY: &str = "git@github.com:lauriszz123/saule-reports.git";
/// GitHub's SSH host key, as https://api.github.com/meta publishes it.
const GITHUB: &str =
    "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
const PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";
const BUSYBOX: &str = "/usr/bin/busybox";
/// How long a report is kept in the repository, and how many of a
/// machine's newest are kept however old.
const KEEP_DAYS: u64 = 14;
const KEEP_NEWEST: usize = 5;

/// The key to send with: the one on the data disk, or one on a drive,
/// taken onto it first. None: reports are not sent.
pub fn key() -> Option<PathBuf> {
    let kept = Path::new(KEY);
    if let Ok(entries) = fs::read_dir(MEDIA) {
        for entry in entries.flatten() {
            let found = entry.path().join(ON_DRIVE);
            // Whoever made the drive put it there: no link, no end of bytes.
            let Ok(text) = crate::files::read_small(&found, 64 * 1024) else { continue };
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
            .stderr(Stdio::piped())
            .output()
            .map_err(|_| "The command-line tools are not installed.".to_string())?;
        if status.status.success() {
            Ok(())
        } else {
            Err(format!(
                "git {} failed ({}): {}",
                args[0],
                status.status,
                String::from_utf8_lossy(&status.stderr).trim()
            ))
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
    if let Err(said) = run(&["push", "-q", REPOSITORY, &format!("HEAD:refs/heads/{branch}")]) {
        let _ = fs::write(FAILED, format!("{moment}: {said}\n"));
        return Err("Unable to send. Check the internet connection.".to_string());
    }
    let _ = fs::remove_file(FAILED);

    // Sent: this machine's old reports go. Nothing said when that fails;
    // the next report tries again.
    let mine = branch.rsplit_once('/').map(|(m, _)| m.to_string()).unwrap_or_default();
    let listed = Command::new(&git)
        .args(["ls-remote", "--heads", REPOSITORY, &format!("refs/heads/{mine}/*")])
        .current_dir(work)
        .env("PATH", PATH)
        .env("HOME", work)
        .env("GIT_SSH_COMMAND", &ssh)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    if let (Ok(listed), Some(cutoff)) = (listed, cutoff()) {
        let refs: Vec<String> = String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| line.split_whitespace().nth(1).map(String::from))
            .collect();
        let going = stale(&refs, &cutoff, KEEP_NEWEST);
        if !going.is_empty() {
            let mut args = vec!["push", "-q", "--delete", REPOSITORY];
            args.extend(going.iter().map(String::as_str));
            let _ = run(&args);
        }
    }
    Ok(())
}

/// The moment [`KEEP_DAYS`] days ago, as a report's moment is written
/// (`2026-12-14-223357`, report.rs's `stamp`).
fn cutoff() -> Option<String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let then = now.checked_sub(KEEP_DAYS * 24 * 60 * 60)?;
    let out = Command::new(BUSYBOX)
        .args(["date", "-d", &format!("@{then}"), "+%Y-%m-%d-%H%M%S"])
        .output()
        .ok()?;
    let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
    is_moment(&said).then_some(said)
}

/// Whether `text` is a moment as a report's is written: digits and
/// dashes, `YYYY-MM-DD-HHMMSS`, so that two compare as their times do.
fn is_moment(text: &str) -> bool {
    text.len() == 17
        && text.char_indices().all(|(i, c)| if matches!(i, 4 | 7 | 10) { c == '-' } else { c.is_ascii_digit() })
}

/// Of a machine's report branches (`refs/heads/reports/MACHINE/MOMENT`),
/// those to delete: older than `cutoff`, past the newest `keep`. A branch
/// whose moment is not one is never deleted.
pub fn stale(refs: &[String], cutoff: &str, keep: usize) -> Vec<String> {
    let mut dated: Vec<(&str, &String)> = refs
        .iter()
        .filter_map(|r| r.rsplit('/').next().filter(|m| is_moment(m)).map(|m| (m, r)))
        .collect();
    dated.sort_by(|a, b| b.0.cmp(a.0));
    dated.into_iter().skip(keep).filter(|(moment, _)| *moment < cutoff).map(|(_, r)| r.clone()).collect()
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

    fn refs(moments: &[&str]) -> Vec<String> {
        moments.iter().map(|m| format!("refs/heads/reports/Iconia/{m}")).collect()
    }

    #[test]
    fn reports_older_than_the_cutoff_go_but_the_newest_stay() {
        let all = refs(&[
            "2026-11-01-100000",
            "2026-12-14-223357",
            "2026-11-20-090000",
            "2026-11-02-100000",
            "2026-12-01-120000",
            "2026-11-30-235959",
            "2026-11-03-100000",
        ]);
        let going = stale(&all, "2026-11-30-235959", 2);
        assert_eq!(
            going,
            refs(&["2026-11-20-090000", "2026-11-03-100000", "2026-11-02-100000", "2026-11-01-100000"])
        );
    }

    #[test]
    fn the_newest_stay_however_old() {
        let all = refs(&["2025-01-01-000000", "2025-01-02-000000"]);
        assert!(stale(&all, "2026-12-01-000000", 5).is_empty());
        assert_eq!(stale(&all, "2026-12-01-000000", 1), refs(&["2025-01-01-000000"]));
    }

    #[test]
    fn a_branch_that_is_not_a_report_s_is_never_deleted() {
        let all = vec![
            "refs/heads/reports/Iconia/now".to_string(),
            "refs/heads/main".to_string(),
            "refs/heads/reports/Iconia/2020-01-01-000000".to_string(),
        ];
        assert_eq!(stale(&all, "2026-01-01-000000", 0), vec!["refs/heads/reports/Iconia/2020-01-01-000000".to_string()]);
        assert!(is_moment("2026-12-14-223357"));
        assert!(!is_moment("2026-12-14-22335x"));
    }

    #[test]
    fn only_a_private_key_is_taken_from_a_drive() {
        assert!(looks_like_key(b"-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n"));
        assert!(!looks_like_key(b"ssh-ed25519 AAAA public"));
        assert!(!looks_like_key(b""));
    }
}

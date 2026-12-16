//! The command-line tools the system comes with (`config/packages.list`,
//! in the image as /usr/share/saule/packages.list).
//!
//! A machine installed from a stick has them from it: what the stick (or
//! an update, the web engine) left on the data disk
//! (`var/cache/pkg/incoming`) is installed here, at the
//! first start, in the background. One updated from before there were
//! any, or since the list grew, gets what it is missing from Ubuntu's
//! archive, once there is a network: tried a minute after the start, and
//! while it fails again after ten minutes, then twenty, forty, and so on
//! up to six hours ([`RETRY`], [`RETRY_MOST`]).
//!
//! pkg is work nobody waits for, and the most a netbook does: reading
//! Ubuntu's index of packages takes it 150 MB and most of a minute of
//! its processor, and unpacking a browser, minutes. So it runs last in
//! line for the processor and the disk, and is the first program ended
//! when memory runs out ([`background`]): the desktop and its apps never
//! wait for it, and are never ended in its stead. Retried every ten
//! minutes, a failing install kept the netbook's processor busy with the
//! desktop doing nothing.
//!
//! How it goes, in `tools`, tabs between:
//!
//!   state   idle | installing | done | failed
//!   done    COUNT  TOTAL          (installing: how far)
//!   package NAME                  (installing: which)

use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::files;

const LIST: &str = "/usr/share/saule/packages.list";
const INSTALLED: &str = "/data/system/var/lib/pkg/installed";
const PKG: &str = "/bin/pkg";
/// Where the installer leaves the packages a stick carries.
const INCOMING: &str = "/data/system/var/cache/pkg/incoming";

/// How long after a failed install the next is tried, the first time;
/// twice as long each time after, up to [`RETRY_MOST`].
const RETRY: Duration = Duration::from_secs(600);
const RETRY_MOST: Duration = Duration::from_secs(6 * 3600);

pub fn start() {
    if !Path::new("/data/system").is_dir() || !Path::new(PKG).exists() || !Path::new(LIST).exists()
    {
        return;
    }
    std::thread::spawn(|| {
        let mut first = true;
        let mut wait = RETRY;
        let mut failed = || {
            std::thread::sleep(wait);
            wait = (wait * 2).min(RETRY_MOST);
        };
        loop {
            // What the stick or an update left first, for as long as it
            // is there: no network is needed for it. A package of the
            // system's own (the web engine, `saule-webkit`) can come
            // without the Ubuntu libraries it needs, which the list
            // names: they come from the archive below, and the folder
            // is tried again after them.
            let incoming = Path::new(INCOMING);
            let mut held = false;
            // Every update brings the web engine, most often the version
            // already installed: that is not unpacked again (minutes of
            // a netbook's processor at every start after an update).
            let index = fs::read_to_string(incoming.join("index")).unwrap_or_default();
            let have = fs::read_to_string(INSTALLED).unwrap_or_default();
            if incoming.join("index").is_file() && all_installed(&index, &have) {
                let _ = fs::remove_dir_all(incoming);
            }
            if incoming.join("index").is_file() {
                let total = fs::read_to_string(incoming.join("index"))
                    .map(|t| t.lines().count())
                    .unwrap_or(0);
                say("installing", 0, total, "");
                let mut pkg = background(PKG);
                pkg.args(["install", "--from"])
                    .arg(incoming)
                    .args(["--all", "-y"]);
                if run(pkg) {
                    let _ = fs::remove_dir_all(incoming);
                } else {
                    held = true;
                }
            } else if first {
                // The network, which the rest comes over, is a moment
                // behind the start.
                std::thread::sleep(Duration::from_secs(60));
            }
            first = false;
            let missing = missing(&fs::read_to_string(LIST).unwrap_or_default(), &installed());
            if !missing.is_empty() && !install(&missing) {
                say("failed", 0, missing.len(), "");
                failed();
                continue;
            }
            if held {
                if missing.is_empty() {
                    // Nothing came that it was waiting for.
                    say("failed", 0, 0, "");
                    failed();
                }
                continue;
            }
            retire();
            say("done", missing.len(), missing.len(), "");
            settled();
            return;
        }
    });
}

/// Packages the system once came with and has replaced: taken away from
/// a machine that has them, once what replaced each is installed, with
/// what only they needed. GNOME Web (epiphany-browser) was the browser
/// until Web had its own engine.
const RETIRED: [(&str, &str); 1] = [("epiphany-browser", "saule-webkit")];

fn retire() {
    let have = installed();
    let going: Vec<&str> = RETIRED
        .iter()
        .filter(|(old, new)| have.contains(*old) && have.contains(*new))
        .map(|(old, _)| *old)
        .collect();
    if going.is_empty() {
        return;
    }
    let mut pkg = background(PKG);
    pkg.args(["remove", "-y"]).args(&going);
    if run(pkg) {
        let mut pkg = background(PKG);
        pkg.args(["autoremove", "-y"]);
        run(pkg);
    }
}

/// Once the tools are in: the certificates they trust, the language their
/// messages are in, made when it is not (`localedef`, which init would do
/// at the next start), and the index of their manuals.
fn settled() {
    setuid_programs();
    certificates();
    font_rules();
    let localedef = Path::new("/usr/bin/localedef");
    if localedef.exists()
        && !Path::new("/usr/lib/locale/locale-archive").exists()
        && Path::new("/usr/share/i18n/locales/en_US").exists()
    {
        let _ = background("/usr/bin/localedef")
            .args(["-i", "en_US", "-f", "UTF-8", "en_US.UTF-8"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    index_manuals();
}

/// The system's own setuid programs put over the tools' copies, as init
/// does at every start (init/src/software.rs `setuid_over`): the tools
/// fetched at a first start come after it, and the data disk keeps their
/// fusermount3 from mounting anything (Flatpak's document portal).
const SETUID_PROGRAMS: &[&str] = &["fusermount3"];
fn setuid_programs() {
    use std::os::unix::fs::MetadataExt;
    for name in SETUID_PROGRAMS {
        let (own, at) = (format!("/bin/{name}"), format!("/usr/bin/{name}"));
        let (Ok(mine), Ok(theirs)) = (fs::metadata(&own), fs::metadata(&at)) else {
            continue;
        };
        // Already the system's: the same file, on the same file system.
        if mine.dev() == theirs.dev() && mine.ino() == theirs.ino() {
            continue;
        }
        let (Ok(source), Ok(target)) = (std::ffi::CString::new(own), std::ffi::CString::new(at)) else {
            continue;
        };
        // SAFETY: NUL-terminated paths that outlive the call.
        unsafe {
            libc::mount(source.as_ptr(), target.as_ptr(), std::ptr::null(), libc::MS_BIND, std::ptr::null());
        }
    }
}

/// Which fonts Linux apps' generic families are (sans-serif, serif,
/// monospace), and Shine's quick-start fonts kept out of their choosing:
/// the image's `config/fonts.conf`, put among fontconfig's rules where it
/// is not there or is older (the stick's tools have it already; those
/// fetched over the network do not).
const FONT_RULES: &str = "/usr/share/saule/fonts.conf";
const FONT_RULES_AT: &str = "/data/system/etc/fonts/conf.d/10-saule.conf";

fn font_rules() {
    let Ok(wanted) = fs::read(FONT_RULES) else {
        return;
    };
    let at = Path::new(FONT_RULES_AT);
    if !at.parent().is_some_and(Path::is_dir) || fs::read(at).is_ok_and(|now| now == wanted) {
        return;
    }
    let _ = fs::write(at, wanted);
}

/// Where the certificates every HTTPS connection is checked against are
/// gathered (curl, git, Python, …), and where they come from.
const BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
const AUTHORITIES: &str = "/usr/share/ca-certificates";

/// The certificates the tools trust, gathered where they look for them:
/// what ca-certificates' own script does when Ubuntu installs it, which
/// pkg does not run. Every authority the package has is named in
/// /etc/ca-certificates.conf, and `update-ca-certificates` gathers them;
/// without it, they are put together in the bundle directly.
fn certificates() {
    if Path::new(BUNDLE).exists() || !Path::new(AUTHORITIES).is_dir() {
        return;
    }
    let mut names = Vec::new();
    collect_certificates(Path::new(AUTHORITIES), Path::new(""), &mut names);
    names.sort();
    if names.is_empty() {
        return;
    }
    let conf = Path::new("/data/system/etc/ca-certificates.conf");
    let _ = fs::write(
        conf,
        names.iter().map(|n| format!("{n}\n")).collect::<String>(),
    );
    if fs::symlink_metadata("/etc/ca-certificates.conf").is_err() {
        let _ = std::os::unix::fs::symlink(conf, "/etc/ca-certificates.conf");
    }
    let _ = fs::create_dir_all("/data/system/etc/ssl/certs");
    // Mounted, as init puts folders in /etc, so that a sandbox taking
    // /etc/ssl into itself takes the certificates and not a link to the
    // data disk, which it does not have.
    if fs::symlink_metadata("/etc/ssl").is_err() && !bind_folder("/data/system/etc/ssl", "/etc/ssl")
    {
        let _ = std::os::unix::fs::symlink("/data/system/etc/ssl", "/etc/ssl");
    }
    let _ = Command::new("/usr/sbin/update-ca-certificates")
        .arg("--fresh")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if !Path::new(BUNDLE).exists() {
        let bundle: String = names
            .iter()
            .filter_map(|name| fs::read_to_string(Path::new(AUTHORITIES).join(name)).ok())
            .map(|pem| if pem.ends_with('\n') { pem } else { pem + "\n" })
            .collect();
        let _ = fs::write(BUNDLE, bundle);
    }
}

/// The folder `from` mounted at `at`, made for it: false where it could
/// not be, and nothing is left there.
fn bind_folder(from: &str, at: &str) -> bool {
    if fs::create_dir(at).is_err() {
        return false;
    }
    let (Ok(source), Ok(target)) = (std::ffi::CString::new(from), std::ffi::CString::new(at))
    else {
        let _ = fs::remove_dir(at);
        return false;
    };
    // SAFETY: NUL-terminated paths that outlive the call.
    let bound = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            std::ptr::null(),
        ) == 0
    };
    if !bound {
        let _ = fs::remove_dir(at);
    }
    bound
}

/// The `.crt` files under `folder`, named from `AUTHORITIES` down.
fn collect_certificates(folder: &Path, named: &Path, into: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = named.join(entry.file_name());
        let path = entry.path();
        if path.is_dir() {
            collect_certificates(&path, &name, into);
        } else if path.extension().is_some_and(|e| e == "crt") {
            into.push(name.to_string_lossy().into_owned());
        }
    }
}

/// The index `apropos` and `man -k` search, made once when there is none
/// (it takes the netbook a few minutes, so not while anything waits).
fn index_manuals() {
    let mandb = Path::new("/usr/bin/mandb");
    if !mandb.exists() || Path::new("/var/cache/man/index.db").exists() {
        return;
    }
    let _ = background("/usr/bin/mandb")
        .arg("-q")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The packages the list names that are not installed.
fn missing(list: &str, installed: &HashSet<String>) -> Vec<String> {
    list.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(|line| line.split_whitespace())
        .filter(|name| !installed.contains(*name))
        .map(String::from)
        .collect()
}

/// Whether every package of a folder's `index` is installed already, at
/// the same version, by pkg's list of what is (`installed`): both a
/// package a line, its name and version first, tabs between.
fn all_installed(index: &str, installed: &str) -> bool {
    let have: HashSet<(&str, &str)> = installed
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            Some((fields.next()?, fields.next()?))
        })
        .collect();
    let mut any = false;
    for line in index.lines().filter(|line| !line.trim().is_empty()) {
        let mut fields = line.split('\t');
        let (Some(name), Some(version)) = (fields.next(), fields.next()) else {
            return false;
        };
        if !have.contains(&(name, version)) {
            return false;
        }
        any = true;
    }
    any
}

fn installed() -> HashSet<String> {
    fs::read_to_string(INSTALLED)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split('\t').next())
        .map(String::from)
        .collect()
}

/// `pkg update`, then `pkg install` of them, as it goes in `tools`.
fn install(names: &[String]) -> bool {
    say("installing", 0, 0, "");
    let updated = background(PKG)
        .arg("update")
        .stdout(Stdio::null())
        .status();
    if !updated.is_ok_and(|s| s.success()) {
        return false;
    }
    let mut pkg = background(PKG);
    pkg.args(["install", "-y"]).args(names);
    run(pkg)
}

/// `program`, to be run behind everything else: nice 19, the disk only
/// when nobody else is reading or writing, and ended first when memory
/// runs out. Set in the child before it starts, so that what it starts
/// (dpkg's scripts, a decompressor) is too.
pub fn background(program: &str) -> Command {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(program);
    // SAFETY: only async-signal-safe calls between fork and exec, on a
    // NUL-terminated path and a buffer that lives across the write.
    unsafe {
        command.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
            // ioprio_set(IOPRIO_WHO_PROCESS, self, IOPRIO_CLASS_IDLE << 13).
            libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
            let fd = libc::open(
                c"/proc/self/oom_score_adj".as_ptr(),
                libc::O_WRONLY | libc::O_CLOEXEC,
            );
            if fd >= 0 {
                let score = b"800";
                libc::write(fd, score.as_ptr().cast(), score.len());
                libc::close(fd);
            }
            Ok(())
        });
    }
    command
}

/// Run pkg, telling in `tools` how far it is.
fn run(mut pkg: Command) -> bool {
    let Ok(mut child) = pkg.stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some((count, total, name)) = progress(&line) {
                say("installing", count, total, &name);
            }
        }
    }
    child.wait().is_ok_and(|s| s.success())
}

/// pkg's `(3/40) git 1:2.51.0-1`: how far, of how many, and which.
fn progress(line: &str) -> Option<(usize, usize, String)> {
    let rest = line.strip_prefix('(')?;
    let (counts, rest) = rest.split_once(") ")?;
    let (count, total) = counts.split_once('/')?;
    let name = rest.split_whitespace().next()?.to_string();
    Some((count.parse().ok()?, total.parse().ok()?, name))
}

fn say(state: &str, count: usize, total: usize, name: &str) {
    files::say(
        "tools",
        &[
            format!("state\t{state}"),
            format!("done\t{count}\t{total}"),
            format!("package\t{name}"),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE: &str = "saule-webkit\t2.54.4-saule202612112314\tlibc6,libgles2\t\tpool/saule/saule-webkit.deb\t1a7d\t40364432\t139128\tweb\t0\tWPE WebKit\n";

    #[test]
    fn an_engine_installed_at_the_same_version_is_not_installed_again() {
        let have = "foot\t1.16\tasked\nsaule-webkit\t2.54.4-saule202612112314\tasked\n";
        assert!(all_installed(ENGINE, have));
    }

    #[test]
    fn a_new_or_missing_engine_is_installed() {
        assert!(!all_installed(ENGINE, "saule-webkit\t2.54.3-saule1\tasked\n"));
        assert!(!all_installed(ENGINE, "foot\t1.16\tasked\n"));
        assert!(!all_installed(ENGINE, ""));
        let two = format!("{ENGINE}foot\t1.17\t\n");
        assert!(!all_installed(&two, "saule-webkit\t2.54.4-saule202612112314\tasked\nfoot\t1.16\tasked\n"));
    }

    #[test]
    fn an_empty_or_broken_index_is_left_to_pkg() {
        assert!(!all_installed("", "foot\t1.16\tasked\n"));
        assert!(!all_installed("saule-webkit\n", "saule-webkit\t1\tasked\n"));
    }

    #[test]
    fn what_the_list_has_and_is_not_installed_is_missing() {
        let list = "# shells\nbash zsh\n\n# editors\nneovim  nano\n";
        let has: HashSet<String> = ["zsh".to_string(), "nano".to_string()].into();
        assert_eq!(missing(list, &has), ["bash", "neovim"]);
    }

    #[test]
    fn pkg_s_progress_is_read() {
        assert_eq!(
            progress("(3/40) git 1:2.51.0-1"),
            Some((3, 40, "git".into()))
        );
        assert_eq!(progress("To install: 40 packages"), None);
    }
}

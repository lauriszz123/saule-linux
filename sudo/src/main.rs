//! sudo — a command as root, for the person whose machine it is, after
//! their password: the one the lock screen asks for (kept by the system
//! in /data/account/password; with none set, none is asked).
//!
//!   sudo COMMAND [ARGUMENTS…]   as root
//!   sudo -u NAME COMMAND…       as the account NAME
//!   sudo -i | -s                a shell as root
//!   sudo -k                     ask for the password next time
//!   sudo -v                     ask now, and remember it
//!
//! Only the person's account may (uid 1000, init's `person.rs`). Once the
//! password has been given in a terminal, it is not asked there again for
//! five minutes, as on a Mac.
//!
//! It runs setuid root from the system's own image (the disks are mounted
//! without setuid): the command gets a clean environment, with what it
//! needs to draw in the terminal and say who asked (`SUDO_USER`, …).

use std::ffi::CString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::{Duration, SystemTime};

/// The person's account.
const PERSON: libc::uid_t = 1000;
const PASSWORD: &str = "/data/account/password";
const STAMPS: &str = "/run/sudo";
const REMEMBERED: Duration = Duration::from_secs(5 * 60);
const TRIES: u32 = 3;
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/sbin:/bin:/usr/sbin:/usr/bin";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // SAFETY: plain system calls.
    let (asker, effective) = unsafe { (libc::getuid(), libc::geteuid()) };
    if effective != 0 {
        fail("sudo is not set up to run as root on this system.");
    }
    if asker != 0 && asker != PERSON {
        fail("this account may not use sudo.");
    }

    let mut user = String::from("root");
    let mut shell = false;
    let mut rest = args.as_slice();
    while let Some(first) = rest.first() {
        match first.as_str() {
            "-u" => {
                let Some(name) = rest.get(1) else {
                    usage();
                };
                user = name.clone();
                rest = &rest[2..];
            }
            "-i" | "-s" => {
                shell = true;
                rest = &rest[1..];
            }
            "-k" => {
                forget(asker);
                if rest.len() == 1 {
                    exit(0);
                }
                rest = &rest[1..];
            }
            "-v" => {
                allowed(asker);
                exit(0);
            }
            "-h" | "--help" => usage(),
            "--" => {
                rest = &rest[1..];
                break;
            }
            _ => break,
        }
    }
    if rest.is_empty() && !shell {
        usage();
    }
    allowed(asker);

    let Some(target) = account(&user) else {
        fail(&format!("there is no account “{user}”."));
    };
    let mut command: Vec<String> = rest.to_vec();
    if shell {
        command = vec![target.shell.clone()];
        if !rest.is_empty() {
            command.push("-c".into());
            command.push(rest.join(" "));
        }
    }
    run(asker, &target, &command);
}

fn usage() -> ! {
    eprintln!("usage: sudo [-u NAME] COMMAND [ARGUMENTS…] | sudo -i | sudo -k | sudo -v");
    exit(1);
}

fn fail(said: &str) -> ! {
    eprintln!("sudo: {said}");
    exit(1);
}

/// Go on only once the password has been given: just now, or here not
/// five minutes ago.
fn allowed(asker: libc::uid_t) {
    if asker == 0 {
        return;
    }
    let kept = fs::read_to_string(PASSWORD).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let Some(kept) = kept else {
        return;
    };
    let stamp = stamp_file(asker);
    if fresh(&stamp) {
        remember(&stamp);
        return;
    }
    for tried in 1..=TRIES {
        let Some(given) = ask_password("Password:") else {
            fail("a password is needed, and there is no terminal to ask it in.");
        };
        if saule_password::is(&kept, &given) {
            remember(&stamp);
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
        if tried < TRIES {
            eprintln!("Sorry, try again.");
        }
    }
    fail("the password was wrong 3 times.");
}

/// Read a line from the terminal without showing it.
fn ask_password(prompt: &str) -> Option<String> {
    let tty = fs::OpenOptions::new().read(true).write(true).open("/dev/tty").ok()?;
    use std::os::fd::AsRawFd;
    let fd = tty.as_raw_fd();
    // SAFETY: termios is plain data, filled by tcgetattr.
    let mut was: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: fd is open; was is a valid termios.
    let hidden = unsafe { libc::tcgetattr(fd, &mut was) } == 0;
    if hidden {
        let mut quiet = was;
        quiet.c_lflag &= !(libc::ECHO);
        quiet.c_lflag |= libc::ECHONL;
        // SAFETY: as above.
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) };
    }
    let mut out = &tty;
    let _ = write!(out, "{prompt} ");
    let _ = out.flush();
    let mut line = String::new();
    let read = io::BufReader::new(&tty).read_line(&mut line);
    if hidden {
        // SAFETY: as above.
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &was) };
    }
    read.ok()?;
    Some(line.trim_end_matches(['\n', '\r']).to_string())
}

/// Where it is remembered that `asker` gave the password in this
/// terminal: one file each, in memory.
/// The terminal is the one the session is in (`/dev/tty`), by its device
/// number: the same for `sudo tee` in a pipe as for `sudo true` before
/// it, though the one's input is the pipe.
fn stamp_file(asker: libc::uid_t) -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let tty = fs::File::open("/dev/tty")
        .and_then(|file| file.metadata())
        .map(|meta| format!("tty{}", meta.rdev()))
        .unwrap_or_else(|_| String::from("none"));
    Path::new(STAMPS).join(format!("{asker}-{tty}"))
}

fn fresh(stamp: &Path) -> bool {
    fs::metadata(stamp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| SystemTime::now().duration_since(at).ok())
        .is_some_and(|age| age < REMEMBERED)
}

fn remember(stamp: &Path) {
    let _ = fs::create_dir_all(STAMPS);
    let _ = fs::set_permissions(STAMPS, fs::Permissions::from_mode(0o700));
    let _ = fs::write(stamp, "");
}

fn forget(asker: libc::uid_t) {
    let prefix = format!("{asker}-");
    if let Ok(entries) = fs::read_dir(STAMPS) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

struct Account {
    name: String,
    uid: libc::uid_t,
    gid: libc::gid_t,
    home: String,
    shell: String,
}

/// The account called `name`, from /etc/passwd.
fn account(name: &str) -> Option<Account> {
    let passwd = fs::read_to_string("/etc/passwd").ok()?;
    parse_account(&passwd, name)
}

fn parse_account(passwd: &str, name: &str) -> Option<Account> {
    passwd.lines().find_map(|line| {
        let f: Vec<&str> = line.split(':').collect();
        (f.len() >= 7 && f[0] == name).then(|| Account {
            name: f[0].to_string(),
            uid: f[2].parse().unwrap_or(u32::MAX),
            gid: f[3].parse().unwrap_or(u32::MAX),
            home: f[5].to_string(),
            shell: if Path::new(f[6]).exists() { f[6].to_string() } else { "/bin/sh".to_string() },
        })
        .filter(|a| a.uid != u32::MAX && a.gid != u32::MAX)
    })
}

/// Become `target` and run `command`, in a clean environment.
fn run(asker: libc::uid_t, target: &Account, command: &[String]) -> ! {
    let name = CString::new(target.name.as_bytes()).unwrap_or_default();
    // SAFETY: plain system calls; name is NUL-terminated.
    unsafe {
        if libc::initgroups(name.as_ptr(), target.gid) != 0
            || libc::setgid(target.gid) != 0
            || libc::setuid(target.uid) != 0
        {
            fail("could not become that account.");
        }
    }
    let mut env: Vec<(String, String)> = Vec::new();
    for keep in ["TERM", "COLORTERM", "LANG", "LANGUAGE", "TZ", "SAULE_DISPLAY", "XDG_RUNTIME_DIR"] {
        if let Ok(value) = std::env::var(keep) {
            env.push((keep.into(), value));
        }
    }
    for (key, value) in std::env::vars() {
        if key.starts_with("LC_") {
            env.push((key, value));
        }
    }
    env.push(("PATH".into(), PATH.into()));
    env.push(("HOME".into(), target.home.clone()));
    env.push(("USER".into(), target.name.clone()));
    env.push(("LOGNAME".into(), target.name.clone()));
    env.push(("SHELL".into(), target.shell.clone()));
    env.push(("SUDO_UID".into(), asker.to_string()));
    // SAFETY: a plain system call.
    env.push(("SUDO_GID".into(), unsafe { libc::getgid() }.to_string()));
    if let Some(asked) = passwd_name(asker) {
        env.push(("SUDO_USER".into(), asked));
    }
    env.push(("SUDO_COMMAND".into(), command.join(" ")));

    let program = &command[0];
    let mut cmd = std::process::Command::new(program);
    cmd.args(&command[1..]).env_clear().envs(env);
    use std::os::unix::process::CommandExt;
    let error = cmd.exec();
    fail(&format!("{program}: {error}"));
}

fn passwd_name(uid: libc::uid_t) -> Option<String> {
    let passwd = fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let f: Vec<&str> = line.split(':').collect();
        (f.len() >= 3 && f[2].parse::<u32>().ok() == Some(uid)).then(|| f[0].to_string())
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_is_read_from_passwd() {
        let passwd = "root:x:0:0:root:/root:/bin/sh\nada:x:1000:1000:Ada:/data/home/ada:/nowhere/zsh\n";
        let ada = parse_account(passwd, "ada").unwrap();
        assert_eq!((ada.uid, ada.gid), (1000, 1000));
        assert_eq!(ada.home, "/data/home/ada");
        assert_eq!(ada.shell, "/bin/sh");
        assert!(parse_account(passwd, "bob").is_none());
    }

    #[test]
    fn a_stamp_is_fresh_for_five_minutes() {
        let at = std::env::temp_dir().join(format!("saule-sudo-{}", std::process::id()));
        assert!(!fresh(&at));
        fs::write(&at, "").unwrap();
        assert!(fresh(&at));
        let _ = fs::remove_file(&at);
    }
}

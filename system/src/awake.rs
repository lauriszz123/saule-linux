//! What is under way that a computer left alone does not sleep through,
//! as a Mac's: something being downloaded, copied or installed, or sound.
//! What an app says for itself (a film, a call) the window manager knows
//! (saule-wm's `Awake`); this is what can be seen without being told, by
//! any program: a page's download, `wget` in a terminal, Steam's.
//!
//! Looked at only as the computer is about to sleep by itself, never at
//! rest: it costs nothing until then.

use std::fs;
use std::path::Path;
use std::time::Duration;

/// How long the network and the disks are watched for.
const WATCHED: Duration = Duration::from_secs(5);

/// More than this a second, over `WATCHED`, is something being fetched
/// or copied: well over what apps say to their servers at rest (a chat's
/// messages, a mail program looking), and under a slow line's download.
const NETWORK: u64 = 64 * 1024;
const DISKS: u64 = 1024 * 1024;

/// Programs that install or make things, which take their time over it
/// without the network or a disk being busy all through.
const INSTALLERS: [&str; 9] = [
    "pkg", "saule-install", "dpkg", "apt-get", "mkfs.ext4", "mkfs.vfat", "mkfs.exfat", "mkfs.ntfs", "e2fsck",
];

/// What the computer is not to sleep through now, in a few words, if
/// anything is.
pub fn busy() -> Option<String> {
    busy_in(Path::new("/"), WATCHED)
}

fn busy_in(root: &Path, watched: Duration) -> Option<String> {
    if let Some(what) = installing(&root.join("run/saule/system")) {
        return Some(what.to_string());
    }
    if let Some(name) = installer(&root.join("proc")) {
        return Some(format!("{name} is running"));
    }
    if let Some(name) = playing(&root.join("proc")) {
        return Some(format!("sound from {name}"));
    }
    let net = root.join("proc/net/dev");
    let disks = root.join("proc/diskstats");
    let before = (network_bytes(&read(&net)), disk_bytes(&read(&disks)));
    std::thread::sleep(watched);
    let after = (network_bytes(&read(&net)), disk_bytes(&read(&disks)));
    let rate = |a: u64, b: u64| (b.saturating_sub(a) as f64 / watched.as_secs_f64()) as u64;
    let (network, disks) = (rate(before.0, after.0), rate(before.1, after.1));
    if network >= NETWORK {
        return Some(format!("a download or upload ({} KB/s)", network / 1024));
    }
    if disks >= DISKS {
        return Some(format!("files being copied ({} MB/s)", disks / 1024 / 1024));
    }
    None
}

/// An update, an app or tools being fetched or installed by this service
/// itself, as its own files say (`FOLDER`).
fn installing(folder: &Path) -> Option<&'static str> {
    let under_way = |file: &str, names: [&str; 2]| {
        read(&folder.join(file)).lines().any(|line| {
            let mut words = line.split_whitespace();
            let (name, state) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
            names.contains(&name) && matches!(state, "downloading" | "installing" | "removing" | "preparing")
        })
    };
    [
        ("update", "a system update"),
        ("apps", "an app being installed"),
        ("packages", "packages being updated"),
        ("graphics", "a graphics driver"),
        ("tools", "the command-line tools being installed"),
    ]
    .into_iter()
    .find(|(file, _)| under_way(file, ["state", "online"]))
    .map(|(_, what)| what)
}

fn installer(proc: &Path) -> Option<String> {
    for entry in fs::read_dir(proc).ok()?.flatten() {
        if !entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let name = read(&entry.path().join("comm"));
        if INSTALLERS.contains(&name.trim()) && !asking(&entry.path()) {
            return Some(name.trim().to_string());
        }
    }
    None
}

/// Whether the program waits for somebody to type: reading (the system
/// call 0) what it is given to read (0). Left at "Continue?", it would
/// keep the computer awake until somebody answered.
fn asking(process: &Path) -> bool {
    read(&process.join("syscall")).starts_with("0 0x0 ")
}

/// The program that has sound playing on any card, by its name. The
/// system's own forwarding of it (`sound.rs`) runs whether anything plays
/// or not, and is left out: what plays is on the loopback card then.
fn playing(proc: &Path) -> Option<String> {
    let folders = |path: &Path| -> Vec<std::path::PathBuf> {
        fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect()
    };
    let named = |path: &Path, start: &str, end: &str| {
        path.file_name().is_some_and(|n| {
            let n = n.to_string_lossy();
            n.starts_with(start) && n.ends_with(end)
        })
    };
    for card in folders(&proc.join("asound")).iter().filter(|p| named(p, "card", "")) {
        for pcm in folders(card).iter().filter(|p| named(p, "pcm", "p")) {
            for sub in folders(pcm).iter().filter(|p| named(p, "sub", "")) {
                let status = read(&sub.join("status"));
                if !status.lines().any(|line| line.trim() == "state: RUNNING") {
                    continue;
                }
                let owner = status
                    .lines()
                    .find_map(|line| line.strip_prefix("owner_pid"))
                    .map(|rest| rest.trim_start_matches([' ', ':']).trim().to_string())
                    .unwrap_or_default();
                let name = read(&proc.join(owner).join("comm")).trim().to_string();
                if name == "alsaloop" {
                    continue;
                }
                return Some(if name.is_empty() { "an app".into() } else { name });
            }
        }
    }
    None
}

/// Every byte in and out of every interface but the machine's own.
fn network_bytes(dev: &str) -> u64 {
    dev.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim() != "lo")
        .map(|(_, rest)| {
            let numbers: Vec<u64> = rest.split_whitespace().filter_map(|n| n.parse().ok()).collect();
            numbers.first().unwrap_or(&0) + numbers.get(8).unwrap_or(&0)
        })
        .sum()
}

/// Every byte read from and written to the drives: the drives themselves,
/// not their partitions, nor memory made to look like one (zram, loop).
fn disk_bytes(stats: &str) -> u64 {
    stats
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|f| f.len() > 9 && whole_drive(f[2]))
        .map(|f| (f[5].parse::<u64>().unwrap_or(0) + f[9].parse::<u64>().unwrap_or(0)) * 512)
        .sum()
}

fn whole_drive(name: &str) -> bool {
    let last_digit = name.ends_with(|c: char| c.is_ascii_digit());
    if name.starts_with("sd") || name.starts_with("vd") || name.starts_with("hd") {
        return !last_digit;
    }
    (name.starts_with("nvme") || name.starts_with("mmcblk")) && !name.contains('p')
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SOON: Duration = Duration::from_millis(100);

    fn root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("saule-awake-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn put(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn quiet(root: &Path) {
        put(root, "run/saule/system/update", "version 1\nstate idle\nonline current\n");
        put(root, "run/saule/system/apps", "state idle\n");
        put(root, "run/saule/system/tools", "state\tdone\n");
        put(root, "proc/net/dev", "h\nh\n    lo: 9 0 0 0 0 0 0 0 9 0\n  eth0: 1000 1 0 0 0 0 0 0 500 1 0\n");
        put(root, "proc/diskstats", "   8  0 sda 1 0 100 0 1 0 100 0 0 0 0\n 252 0 zram0 1 0 9000000 0 1 0 9000000 0 0 0 0\n");
        put(root, "proc/1/comm", "init\n");
    }

    #[test]
    fn at_rest_nothing_keeps_it_awake() {
        let root = root("rest");
        quiet(&root);
        // Paused, a player's stream is not running; the forwarding is
        // the system's own.
        put(&root, "proc/asound/card1/pcm0p/sub0/status", "state: PREPARED\nowner_pid   : 40\n");
        put(&root, "proc/asound/card0/pcm0p/sub0/status", "state: RUNNING\nowner_pid   : 41\n");
        put(&root, "proc/41/comm", "alsaloop\n");
        assert_eq!(busy_in(&root, SOON), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sound_installing_and_an_update_each_do() {
        let root = root("each");
        quiet(&root);
        put(&root, "proc/asound/card7/pcm0p/sub1/status", "state: RUNNING\nowner_pid   : 42\n");
        put(&root, "proc/42/comm", "mpv\n");
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("sound from mpv"));
        put(&root, "proc/43/comm", "pkg\n");
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("pkg is running"));
        put(&root, "run/saule/system/update", "state idle\nonline downloading\nprogress 1 2\n");
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("a system update"));
        put(&root, "run/saule/system/update", "state idle\nonline available\n");
        put(&root, "run/saule/system/tools", "state\tinstalling\n");
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("the command-line tools being installed"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_download_and_a_copy_are_seen_by_what_goes_through() {
        let root = root("through");
        quiet(&root);
        let later = |file: &'static str, text: &'static str| {
            let root = root.clone();
            std::thread::spawn(move || {
                std::thread::sleep(SOON / 2);
                put(&root, file, text);
            })
        };
        let fetched = later("proc/net/dev", "h\nh\n    lo: 9 0 0 0 0 0 0 0 9 0\n  eth0: 900000 1 0 0 0 0 0 0 500 1 0\n");
        assert!(busy_in(&root, SOON).unwrap().starts_with("a download or upload"));
        fetched.join().unwrap();
        // What goes round inside the machine is not one.
        let inside = later("proc/net/dev", "h\nh\n    lo: 90000000 0 0 0 0 0 0 0 9 0\n  eth0: 900100 1 0 0 0 0 0 0 500 1 0\n");
        assert_eq!(busy_in(&root, SOON), None);
        inside.join().unwrap();
        let copied = later("proc/diskstats", "   8  0 sda 1 0 100 0 1 0 900000 0 0 0 0\n");
        assert!(busy_in(&root, SOON).unwrap().starts_with("files being copied"));
        copied.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn drives_are_counted_once_and_memory_not_at_all() {
        assert!(whole_drive("sda") && whole_drive("nvme0n1") && whole_drive("mmcblk0"));
        assert!(!whole_drive("sda1") && !whole_drive("nvme0n1p2") && !whole_drive("mmcblk0p1"));
        assert!(!whole_drive("zram0") && !whole_drive("loop3"));
    }

    #[test]
    fn an_installer_left_at_its_question_keeps_nothing_awake() {
        let root = root("question");
        let process = root.join("proc/77");
        fs::create_dir_all(&process).unwrap();
        fs::write(process.join("comm"), "pkg\n").unwrap();
        fs::write(process.join("syscall"), "running\n").unwrap();
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("pkg is running"));
        // Reading what is typed, by `read` (0) from standard input (0).
        fs::write(process.join("syscall"), "0 0x0 0x7ffd3c 0x400 0x0 0x0 0x0 0x7ffd10 0x7f00\n").unwrap();
        assert_eq!(busy_in(&root, SOON), None);
        // Reading a file, or what its own child says, is work.
        fs::write(process.join("syscall"), "0 0x5 0x7ffd3c 0x400 0x0 0x0 0x0 0x7ffd10 0x7f00\n").unwrap();
        assert_eq!(busy_in(&root, SOON).as_deref(), Some("pkg is running"));
        let _ = fs::remove_dir_all(&root);
    }
}

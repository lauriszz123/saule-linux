//! The accounts programs run as, from `/etc/passwd` and `/etc/group`.
//!
//! Init is the only process that stays root. The session (the display
//! server) runs as its own system account, `display`, the way macOS runs
//! its WindowServer as `_windowserver`: it can reach the screen and the input
//! devices through its groups, and nothing else root could.

use crate::standing::Standing;
use std::path::{Path, PathBuf};

/// Where each account's private runtime directory lives (`XDG_RUNTIME_DIR`).
/// Saule's services (IPC sockets) are created in it.
const RUNTIME_ROOT: &str = "/run/user";

#[derive(Clone, Debug)]
pub struct Account {
    pub name: String,
    pub uid: libc::uid_t,
    pub gid: libc::gid_t,
    /// Supplementary groups: every group in `/etc/group` that lists the account.
    pub groups: Vec<libc::gid_t>,
    /// Its home in memory. (`/etc/passwd` names the one on the data disk,
    /// once that is there: `person::live_on_disk`.)
    pub home: PathBuf,
}

impl Account {
    pub fn is_root(&self) -> bool {
        self.uid == 0
    }

    /// Look `name` up in `/etc/passwd` and `/etc/group`.
    pub fn find(name: &str) -> Option<Account> {
        let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
        let line = passwd
            .lines()
            .map(|line| line.split(':').collect::<Vec<_>>())
            .find(|fields| fields.len() >= 6 && fields[0] == name)?;

        let mut account = Account {
            name: name.into(),
            uid: line[2].parse().ok()?,
            gid: line[3].parse().ok()?,
            groups: Vec::new(),
            home: in_memory(line[5]),
        };

        let group = std::fs::read_to_string("/etc/group").unwrap_or_default();
        for fields in group
            .lines()
            .map(|line| line.split(':').collect::<Vec<_>>())
        {
            if fields.len() < 4 || !fields[3].split(',').any(|member| member == name) {
                continue;
            }
            if let Ok(gid) = fields[2].parse() {
                account.groups.push(gid);
            }
        }

        Some(account)
    }

    /// `XDG_RUNTIME_DIR` for this account.
    pub fn runtime_dir(&self) -> PathBuf {
        Path::new(RUNTIME_ROOT).join(self.uid.to_string())
    }

    /// Create the account's home and runtime directories, mode 0700 and
    /// owned by it. Run before every start: the image lives in RAM, so they
    /// are gone after a reboot.
    pub fn prepare(&self) -> std::io::Result<()> {
        for dir in [&self.home, &self.runtime_dir()] {
            std::fs::create_dir_all(dir)?;
            chown(dir, self.uid, self.gid)?;
            chmod(dir, 0o700)?;
        }
        Ok(())
    }
}

/// The home in memory of who has the home `named`: itself, or for one on
/// the data disk the one by its name in `/home`.
fn in_memory(named: &str) -> PathBuf {
    match Path::new(named).strip_prefix(Path::new(crate::storage::MOUNT).join("home")) {
        Ok(name) => Path::new("/home").join(name),
        Err(_) => PathBuf::from(named),
    }
}

/// The gid of group `name`, from `/etc/group`.
pub fn group_id(name: &str) -> Option<libc::gid_t> {
    let group = std::fs::read_to_string("/etc/group").ok()?;
    group
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields.len() >= 3 && fields[0] == name)?
        .get(2)?
        .parse()
        .ok()
}

pub fn chown(path: &Path, uid: libc::uid_t, gid: libc::gid_t) -> std::io::Result<()> {
    std::os::unix::fs::chown(path, Some(uid), Some(gid))
}

pub fn chmod(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// This thread's reach in the file system, made an account's own until this
/// is dropped: root's work in a folder somebody else can write in. A link
/// put there leads no further than the account itself could go, and what
/// is made is the account's from the start.
///
/// Without it an app could put a link where a folder of its home was
/// (`Pictures`, `.cache`) and have root hand it whatever the link names.
/// The kernel keeps this per thread, and takes root's rights over files
/// away with it.
pub struct Reach(());

impl Reach {
    pub fn of(uid: libc::uid_t, gid: libc::gid_t) -> Reach {
        // SAFETY: plain system calls. The group first, while root still.
        unsafe {
            libc::setfsgid(gid);
            libc::setfsuid(uid);
        }
        Reach(())
    }
}

impl Drop for Reach {
    fn drop(&mut self) {
        // SAFETY: plain system calls.
        unsafe {
            libc::setfsuid(libc::geteuid());
            libc::setfsgid(libc::getegid());
        }
    }
}

/// The text of the small file at `path`, which somebody else may have put
/// there: a plain file of at most `most` bytes, not a link, and nothing
/// that would keep the reader waiting (a pipe) or never end (a device).
pub fn read_small(path: &Path, most: u64) -> std::io::Result<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("not a plain file"));
    }
    let mut text = String::new();
    file.take(most).read_to_string(&mut text)?;
    Ok(text)
}

/// Everything the child needs to become `account`, prepared before `fork`:
/// between `fork` and `exec` only async-signal-safe calls are allowed, so no
/// allocation happens there.
pub struct Switch {
    uid: libc::uid_t,
    gid: libc::gid_t,
    groups: Vec<libc::gid_t>,
    sealed: bool,
    /// Its share of the processor and the disk, and its place in line
    /// when memory runs out (`standing.rs`): taken while still root.
    standing: Standing,
}

impl Switch {
    /// For good: what runs as the account, and all it starts, can never
    /// be more (see `apply`).
    pub fn new(account: &Account, standing: Standing) -> Switch {
        Switch {
            uid: account.uid,
            gid: account.gid,
            groups: account.groups.clone(),
            sealed: true,
            standing,
        }
    }

    /// For the person's own apps: the same, except that a set-uid program
    /// still works. The one there is, sudo (saule-linux's sudo/), asks for
    /// the person's password; the window manager and the system's services
    /// stay sealed, and cannot.
    pub fn for_person(account: &Account, standing: Standing) -> Switch {
        Switch {
            sealed: false,
            ..Switch::new(account, standing)
        }
    }

    /// Become the account for good, in the forked child: groups first, then
    /// the group, then the user (after which none of it can be changed
    /// back). When sealed, `no_new_privs` keeps it that way across `exec`:
    /// no set-uid program can hand root back.
    pub fn apply(&self) -> std::io::Result<()> {
        self.standing.apply();
        // SAFETY: plain syscalls; `groups` lives for the call.
        unsafe {
            if libc::setgroups(self.groups.len(), self.groups.as_ptr()) != 0
                || libc::setgid(self.gid) != 0
                || libc::setuid(self.uid) != 0
                || (self.sealed && libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0)
            {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_home_on_the_disk_has_one_in_memory() {
        assert_eq!(in_memory("/data/home/ada"), Path::new("/home/ada"));
        assert_eq!(in_memory("/home/display"), Path::new("/home/display"));
        assert_eq!(in_memory("/root"), Path::new("/root"));
    }


    #[test]
    fn a_small_file_is_read_and_nothing_else_is_waited_for() {
        let folder = std::env::temp_dir().join(format!("saule-small-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let at = |name: &str| folder.join(name);
        std::fs::write(at("said"), "GSK_RENDERER=gl\n").unwrap();
        assert_eq!(read_small(&at("said"), 4096).unwrap(), "GSK_RENDERER=gl\n");
        assert_eq!(read_small(&at("said"), 3).unwrap(), "GSK");
        // A pipe nobody writes to, a file with no end, and a link.
        let pipe = std::ffi::CString::new(at("pipe").to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        assert!(read_small(&at("pipe"), 4096).is_err());
        assert!(read_small(Path::new("/dev/zero"), 4096).is_err());
        std::os::unix::fs::symlink(at("said"), at("link")).unwrap();
        assert!(read_small(&at("link"), 4096).is_err());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Only root can take another's reach: run as root, or not at all.
    #[test]
    fn with_an_account_s_reach_root_does_what_the_account_could() {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: a plain system call.
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let folder = std::env::temp_dir().join(format!("saule-reach-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("root")).unwrap();
        chmod(&folder.join("root"), 0o700).unwrap();
        std::fs::create_dir_all(folder.join("home")).unwrap();
        chown(&folder.join("home"), 1000, 1000).unwrap();
        std::os::unix::fs::symlink(folder.join("root"), folder.join("home/Pictures")).unwrap();
        {
            let _reach = Reach::of(1000, 1000);
            assert!(std::fs::write(folder.join("home/Pictures/x"), "x").is_err());
            assert!(chmod(&folder.join("home/Pictures"), 0o777).is_err());
            std::fs::create_dir(folder.join("home/.cache")).unwrap();
        }
        let made = std::fs::metadata(folder.join("home/.cache")).unwrap();
        assert_eq!((made.uid(), made.gid()), (1000, 1000));
        // And root is itself again.
        std::fs::write(folder.join("root/x"), "x").unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn runtime_dir_is_per_uid() {
        let account = Account {
            name: "display".into(),
            uid: 100,
            gid: 100,
            groups: vec![],
            home: "/home/display".into(),
        };
        assert_eq!(account.runtime_dir(), Path::new("/run/user/100"));
    }
}

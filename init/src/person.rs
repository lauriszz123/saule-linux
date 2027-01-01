//! The person's account: who the machine is for, and what apps run as.
//!
//! The image has two ordinary accounts. `display` is the session's: the
//! window manager, in the groups the screen and the keyboard belong to.
//! `user` is the person's: their files are its, and every app runs as it
//! (`launcher.rs`), in none of those groups.
//!
//! The installer asks who the machine is for and writes a short name for
//! them on the data disk (`/data/account/user`: `ada`), and from then on
//! that is what the person's account is called: the home is
//! `/data/home/ada`, and a terminal's prompt says `ada`.
//!
//! It is the same account under another name (the same user and group
//! numbers), renamed where accounts are listed, `/etc/passwd` and
//! `/etc/group`. Those are in memory, as the whole system is, so this is
//! done at every start, before anything that looks an account up.
//!
//! A machine nobody was named for (started from the stick, or installed
//! before the installer asked) keeps `user`. One with a full name and no
//! short one gets the full name run together in small letters, as a Mac
//! makes one: "Ada Lovelace" is `adalovelace`.
//!
//! Before apps had an account of their own, the session's was the
//! person's too, and one home held the person's files and the window
//! manager's settings alike. [`settle`] takes such a home apart, once.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::account::{self, Account, Reach};
use crate::log;
use crate::storage;

/// What the person's account is called until it is named after them,
/// and its number, which it keeps whatever it is called.
pub const ACCOUNT: &str = "user";
pub const UID: libc::uid_t = 1000;

/// What the window manager keeps in its home: its settings, the one thing
/// of a shared home that is the session's and not the person's.
const SESSIONS_OWN: &str = ".config/saule/wm.conf";

const PASSWD: &str = "/etc/passwd";
const GROUP: &str = "/etc/group";

/// The longest a short name is: what every tool that prints one expects.
const LONGEST: usize = 32;

/// Rename the account called `default` after the person, if the data disk
/// names one. The name the person's account has from now on.
pub fn adopt(default: &str) -> String {
    if !storage::mounted() {
        return default.to_string();
    }
    let folder = Path::new(storage::MOUNT).join("account");
    let read = |name: &str| {
        fs::read_to_string(folder.join(name))
            .ok()
            .and_then(|text| text.lines().next().map(|line| line.trim().to_string()))
            .filter(|line| !line.is_empty())
    };
    let wanted = read("user")
        .filter(|name| valid(name))
        .or_else(|| read("name").and_then(|full| short_from(&full)));
    let Some(wanted) = wanted else {
        return default.to_string();
    };
    if wanted == default {
        return wanted;
    }

    let (Ok(passwd), Ok(group)) = (fs::read_to_string(PASSWD), fs::read_to_string(GROUP)) else {
        return default.to_string();
    };
    let full = read("name").unwrap_or_else(|| wanted.clone());
    let Some(passwd) = renamed_in_passwd(&passwd, default, &wanted, &full) else {
        log::warn(&format!(
            "the account can't be called {wanted}: it stays {default}"
        ));
        return default.to_string();
    };
    let group = renamed_in_group(&group, default, &wanted);
    if write(PASSWD, &passwd).is_err() || write(GROUP, &group).is_err() {
        log::warn("could not rename the person's account");
        return default.to_string();
    }

    // Its home in memory, where caches go, and its home on the disk,
    // when it has one under the name it had.
    let _ = fs::rename(
        Path::new("/home").join(default),
        Path::new("/home").join(&wanted),
    );
    let homes = Path::new(storage::MOUNT).join("home");
    let (old, new) = (homes.join(default), homes.join(&wanted));
    if old.is_dir() && !new.exists() {
        if let Err(error) = fs::rename(&old, &new) {
            log::warn(&format!(
                "could not move {} to {}: {error}",
                old.display(),
                new.display()
            ));
        }
    }

    log::info(&format!("this machine is {wanted}'s"));
    wanted
}

/// Give the person a home of their own on the data disk, where the
/// session's account and theirs shared one: a machine installed before
/// apps ran as the person. Done once, as that system first starts under
/// this init; a machine set up since has nothing to take apart.
///
/// The shared home was the session's account's, under the person's name
/// or, where nobody was named, its own. It becomes the person's, every
/// file in it, but for the window manager's settings, which go to the
/// session's home.
pub fn settle(person: &Account, session: &Account) {
    if !storage::mounted() || person.uid == session.uid {
        return;
    }
    let homes = Path::new(storage::MOUNT).join("home");
    let moved = settle_in(&homes, &person.name, &session.name, session.uid, |home| {
        hand_over(home, person.uid, person.gid);
    });
    if moved {
        log::info(&format!(
            "{}'s files are in a home of their own now",
            person.name
        ));
    }
}

/// [`settle`], under `homes`: whether a shared home was taken apart.
/// `hand_over` makes everything in the person's home theirs.
fn settle_in(
    homes: &Path,
    person: &str,
    session: &str,
    session_uid: u32,
    hand_over: impl FnOnce(&Path),
) -> bool {
    let (own, shared) = (homes.join(person), homes.join(session));
    if !own.exists() {
        // Nobody was named: the shared home is under the session's name.
        // Else a new machine, whose homes have never been shared; made
        // now, so that this is only ever asked once.
        let made = if shared.is_dir() {
            fs::rename(&shared, &own)
        } else {
            fs::create_dir_all(&own)
        };
        if let Err(error) = made {
            log::warn(&format!("could not make {}: {error}", own.display()));
            return false;
        }
    }
    // The session's account's still: a home from before.
    if !fs::metadata(&own).is_ok_and(|home| home.uid() == session_uid) {
        return false;
    }
    let (kept, back) = (own.join(SESSIONS_OWN), shared.join(SESSIONS_OWN));
    if kept.is_file() && !back.exists() {
        if let Some(folder) = back.parent() {
            let _ = fs::create_dir_all(folder);
        }
        let _ = fs::rename(&kept, &back);
    }
    hand_over(&own);
    true
}

/// Make `path` and everything under it `uid`'s and `gid`'s. A link is
/// handed over itself, not what it points at, which may be anywhere.
fn hand_over(path: &Path, uid: u32, gid: u32) {
    let _ = std::os::unix::fs::lchown(path, Some(uid), Some(gid));
    let Ok(kind) = fs::symlink_metadata(path) else {
        return;
    };
    if kind.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            hand_over(&entry.path(), uid, gid);
        }
    }
}

/// The person's folders for what is taken of the screen.
const SCREEN: [&str; 2] = ["Pictures", "Movies"];

/// Where the person's files are, ready for an app to start in: their home
/// on the data disk when there is one, so what they keep outlives a
/// reboot; else their home in memory.
///
/// `session_gid` is the session's group. It may pass through the home, no
/// more, and write in `Pictures` and `Movies`: where the window manager,
/// which is the one program that can see the screen, puts a picture or a
/// recording of it.
///
/// The home's own folder is root's to hand over (it is in one of root's);
/// what is in it the person's apps can have put there, links too, so root
/// goes there with the person's reach alone.
pub fn home_of(person: &Account, session_gid: Option<libc::gid_t>) -> PathBuf {
    let home = storage::home_for(&person.name, person.uid, person.gid).unwrap_or_else(|| {
        if person.home.is_dir() {
            person.home.clone()
        } else {
            PathBuf::from("/")
        }
    });
    if let Some(gid) = session_gid.filter(|_| home != Path::new("/")) {
        let _ = account::chown(&home, person.uid, gid);
        let _ = account::chmod(&home, 0o710);
        let reach = Reach::of(person.uid, person.gid);
        let opened = SCREEN.map(|name| {
            let folder = home.join(name);
            fs::create_dir_all(&folder).and_then(|()| fs::File::open(&folder))
        });
        // The window manager reads what Settings keeps for it (the touch
        // keyboard's layouts) by its path. A Linux app that made `.config`
        // made it the person's alone; the home still lets nobody else by.
        for folder in [".config", ".config/saule", ".config/saule/keyboards"] {
            let folder = home.join(folder);
            if fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) {
                let _ = passable(&folder);
            }
        }
        drop(reach);
        for folder in opened.into_iter().flatten() {
            let _ = lend(&folder, person.uid, gid);
        }
    }
    home
}

/// Name the home on the data disk, `home`, as the person's in
/// `/etc/passwd`. Programs that ask the system where an account's home is
/// and not `$HOME` (Java, for every app it runs) would keep what they keep
/// in the one in memory: gone at a restart, and gigabytes of memory for a
/// game.
pub fn live_on_disk(person: &Account, home: &Path) {
    if !home.starts_with(storage::MOUNT) {
        return;
    }
    let written = fs::read_to_string(PASSWD).and_then(|passwd| match with_home(&passwd, &person.name, home) {
        Some(passwd) => write(PASSWD, &passwd),
        None => Ok(()),
    });
    if let Err(error) = written {
        log::warn(&format!("the account's home could not be named: {error}"));
    }
}

/// `passwd` with `home` as `name`'s; None where it is already, or there is
/// no such account.
fn with_home(passwd: &str, name: &str, home: &Path) -> Option<String> {
    let mut changed = false;
    let lines: Vec<String> = passwd
        .lines()
        .map(|line| {
            let mut fields: Vec<&str> = line.split(':').collect();
            let home = home.to_str().unwrap_or_default();
            if fields.len() >= 7 && fields[0] == name && fields[5] != home && !home.is_empty() {
                fields[5] = home;
                changed = true;
            }
            fields.join(":")
        })
        .collect();
    changed.then(|| lines.join("\n") + "\n")
}

/// Let the group `gid` write in the opened `folder`, if it is `uid`'s own.
/// Set-group: a picture made there is the group's, and stays where the
/// person, whose folder it is, can read and remove it. By the opened
/// folder and not its name, which could have come to mean another.
fn lend(folder: &fs::File, uid: libc::uid_t, gid: libc::gid_t) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let now = folder.metadata()?;
    if !now.is_dir() || now.uid() != uid {
        return Err(std::io::Error::other("not the person's folder"));
    }
    std::os::unix::fs::fchown(folder, None, Some(gid))?;
    folder.set_permissions(fs::Permissions::from_mode(0o2770))
}

/// Where the person's apps keep their caches (`XDG_CACHE_HOME`), with the
/// home `home` on the data disk: beside it, where a cache outlasts a
/// restart and takes no memory. A game's prepared shaders are an hour's
/// work and gigabytes (#158). Saule apps unpack their libraries into
/// `saule` there, which is linked to `memory`: one a power cut left
/// half-written on the disk would be trusted on every start after.
/// `None` when that can't be made: the caches then stay in memory.
///
/// All of it with the person's reach: these are folders their apps write.
pub fn caches(home: &Path, memory: &Path, uid: libc::uid_t, gid: libc::gid_t) -> Option<PathBuf> {
    let _reach = Reach::of(uid, gid);
    let disk = home.join(".cache");
    let unpacked = memory.join(".cache/saule");
    for folder in [&disk, &memory.join(".cache"), &unpacked] {
        fs::create_dir_all(folder).ok()?;
    }
    let link = disk.join("saule");
    let linked = fs::read_link(&link).is_ok_and(|to| to == unpacked);
    if !linked {
        match fs::symlink_metadata(&link) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&link).ok()?,
            Ok(_) => fs::remove_file(&link).ok()?,
            Err(_) => {}
        }
        std::os::unix::fs::symlink(&unpacked, &link).ok()?;
    }
    Some(disk)
}

/// Let others pass through `folder` and, for the last of a path, read what
/// its own files allow; what it says otherwise is kept.
fn passable(folder: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(folder)?.permissions().mode() & 0o7777;
    let list = if folder.ends_with("keyboards") { 0o005 } else { 0o001 };
    account::chmod(folder, mode | list)
}

/// Written beside and renamed over: a reader sees the old list or the new.
fn write(path: &str, text: &str) -> std::io::Result<()> {
    let part = format!("{path}.part");
    fs::write(&part, text)?;
    fs::rename(&part, path)
}

/// Whether `name` can be an account's: a small letter, then small
/// letters, digits, hyphens and underscores.
pub fn valid(name: &str) -> bool {
    let mut chars = name.chars();
    let starts = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    starts
        && name.len() <= LONGEST
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// A short name made of a full one: its letters and digits, small, run
/// together, a letter with a mark on it as the letter without ("Šarūnas"
/// is `sarunas`). `None` when it has none that an account's name can
/// start with (a name written in another alphabet): the account keeps
/// its own.
pub fn short_from(full: &str) -> Option<String> {
    let short: String = full
        .chars()
        .flat_map(char::to_lowercase)
        .map(unmarked)
        .filter(|c| c.is_ascii_alphanumeric())
        .skip_while(|c| c.is_ascii_digit())
        .take(LONGEST)
        .collect();
    valid(&short).then_some(short)
}

/// A small Latin letter without its mark; any other character as it is.
/// The installer's window does the same as a name is typed
/// (../installer/src/model/Installation.sau), so what it shows is what
/// this makes.
fn unmarked(c: char) -> char {
    const LETTERS: [(&str, char); 18] = [
        ("àáâãäåāăą", 'a'),
        ("çćĉċč", 'c'),
        ("ďđ", 'd'),
        ("èéêëēĕėęě", 'e'),
        ("ĝğġģ", 'g'),
        ("ĥħ", 'h'),
        ("ìíîïĩīĭįı", 'i'),
        ("ĵ", 'j'),
        ("ķ", 'k'),
        ("ĺļľŀł", 'l'),
        ("ñńņň", 'n'),
        ("òóôõöøōŏő", 'o'),
        ("ŕŗř", 'r'),
        ("śŝşšß", 's'),
        ("ţťŧ", 't'),
        ("ùúûüũūŭůűų", 'u'),
        ("ýÿŷ", 'y'),
        ("źżž", 'z'),
    ];
    LETTERS
        .iter()
        .find(|(marked, _)| marked.contains(c))
        .map_or(c, |(_, plain)| *plain)
}

/// `/etc/passwd` with the account `old` called `new`, described by the
/// person's full name, its home beside the others under the new name.
/// `None` when there is no `old`, or another account is already called
/// `new`.
fn renamed_in_passwd(passwd: &str, old: &str, new: &str, full: &str) -> Option<String> {
    let name_of = |line: &str| line.split(':').next().unwrap_or("").to_string();
    if passwd.lines().any(|line| name_of(line) == new) {
        return None;
    }
    let mut found = false;
    let lines: Vec<String> = passwd
        .lines()
        .map(|line| {
            let mut fields: Vec<String> = line.split(':').map(str::to_string).collect();
            if fields.len() < 7 || fields[0] != old {
                return line.to_string();
            }
            found = true;
            fields[0] = new.to_string();
            // A colon ends a field and a comma a part of this one.
            fields[4] = full.chars().filter(|c| !":,\n".contains(*c)).collect();
            if let Some(parent) = Path::new(&fields[5]).parent() {
                fields[5] = parent.join(new).to_string_lossy().into_owned();
            }
            fields.join(":")
        })
        .collect();
    found.then(|| lines.join("\n") + "\n")
}

/// `/etc/group` with `old` called `new`: where it is a member, and its
/// own group.
fn renamed_in_group(group: &str, old: &str, new: &str) -> String {
    let lines: Vec<String> = group
        .lines()
        .map(|line| {
            let mut fields: Vec<String> = line.split(':').map(str::to_string).collect();
            if fields.len() < 4 {
                return line.to_string();
            }
            if fields[0] == old {
                fields[0] = new.to_string();
            }
            let members: Vec<&str> = fields[3]
                .split(',')
                .map(|member| if member == old { new } else { member })
                .collect();
            fields[3] = members.join(",");
            fields.join(":")
        })
        .collect();
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of homes to try `settle_in` on, and this process's user,
    /// which owns whatever is made there.
    fn homes(name: &str) -> (PathBuf, u32) {
        let homes = std::env::temp_dir().join(format!("saule-homes-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&homes);
        fs::create_dir_all(&homes).unwrap();
        let uid = fs::metadata(&homes).unwrap().uid();
        (homes, uid)
    }

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn caches_are_kept_on_the_disk_but_saule_apps_unpack_into_memory() {
        let (homes, uid) = homes("caches");
        let gid = fs::metadata(&homes).unwrap().gid();
        let (disk, memory) = (homes.join("data/ada"), homes.join("memory/ada"));
        // Left from before: a folder where the link goes.
        put(disk.join(".cache/saule/apps/old/x"), "x");
        put(disk.join(".cache/mesa_shader_cache/a"), "a");

        assert_eq!(caches(&disk, &memory, uid, gid), Some(disk.join(".cache")));
        let link = disk.join(".cache/saule");
        assert_eq!(fs::read_link(&link).unwrap(), memory.join(".cache/saule"));
        assert!(memory.join(".cache/saule").is_dir());
        assert!(!memory.join(".cache/saule/apps/old").exists());
        assert!(disk.join(".cache/mesa_shader_cache/a").exists());

        // Every start after: the same, and what was unpacked is kept.
        put(memory.join(".cache/saule/apps/new/x"), "x");
        assert_eq!(caches(&disk, &memory, uid, gid), Some(disk.join(".cache")));
        assert!(link.join("apps/new/x").exists());
        let _ = fs::remove_dir_all(&homes);
    }

    /// An app that put a link to a folder of root's where `Pictures` was
    /// had that folder handed to it. Here the folder behind the link is
    /// told apart by whose it is, as there.
    #[test]
    fn only_the_person_s_own_folder_is_lent_to_the_window_manager() {
        use std::os::unix::fs::PermissionsExt;
        let (homes, uid) = homes("lend");
        let gid = fs::metadata(&homes).unwrap().gid();
        let folder = homes.join("Pictures");
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let mode = || fs::metadata(&folder).unwrap().permissions().mode() & 0o7777;
        let opened = fs::File::open(&folder).unwrap();
        assert!(lend(&opened, uid + 1, gid).is_err());
        assert_eq!(mode(), 0o700);
        lend(&opened, uid, gid).unwrap();
        assert_eq!(mode(), 0o2770);
        fs::remove_dir_all(homes).unwrap();
    }

    /// Run as root (or not at all): what an app could plant in its home
    /// before the next one starts.
    #[test]
    fn links_planted_in_a_home_hand_nothing_over() {
        // SAFETY: a plain system call.
        if unsafe { libc::geteuid() } != 0 {
            return;
        }
        let (homes, root) = homes("planted");
        let person = 1000;
        let kept = homes.join("account");
        fs::create_dir(&kept).unwrap();
        let (disk, memory) = (homes.join("data"), homes.join("memory"));
        for home in [&disk, &memory] {
            fs::create_dir(home).unwrap();
            std::os::unix::fs::chown(home, Some(person), Some(person)).unwrap();
        }
        std::os::unix::fs::symlink(&kept, disk.join(".cache")).unwrap();
        assert_eq!(caches(&disk, &memory, person, person), None);
        assert_eq!(fs::metadata(&kept).unwrap().uid(), root);
        fs::remove_file(disk.join(".cache")).unwrap();
        assert!(caches(&disk, &memory, person, person).is_some());
        assert_eq!(fs::metadata(disk.join(".cache")).unwrap().uid(), person);
        assert_eq!(fs::metadata(memory.join(".cache/saule")).unwrap().uid(), person);
        fs::remove_dir_all(homes).unwrap();
    }

    #[test]
    fn the_window_manager_passes_through_a_private_config() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("saule-passable-{}", std::process::id()));
        let keyboards = root.join(".config/saule/keyboards");
        fs::create_dir_all(&keyboards).unwrap();
        for folder in [".config", ".config/saule/keyboards"] {
            fs::set_permissions(root.join(folder), fs::Permissions::from_mode(0o700)).unwrap();
            passable(&root.join(folder)).unwrap();
        }
        let mode = |folder: &str| fs::metadata(root.join(folder)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(".config"), 0o701);
        assert_eq!(mode(".config/saule/keyboards"), 0o705);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_home_shared_under_the_person_s_name_is_taken_apart() {
        let (homes, me) = homes("named");
        put(homes.join("ada/Documents/letter.txt"), "dear");
        put(homes.join("ada/.config/saule/wm.conf"), "wallpaper");
        put(homes.join("ada/.config/saule/editor.conf"), "font");

        let handed = std::cell::Cell::new(false);
        assert!(settle_in(&homes, "ada", "display", me, |home| {
            assert_eq!(home, homes.join("ada"));
            handed.set(true);
        }));
        assert!(handed.get());
        // The person's files stay; the window manager's settings go to
        // its own home.
        assert!(homes.join("ada/Documents/letter.txt").is_file());
        assert!(homes.join("ada/.config/saule/editor.conf").is_file());
        assert!(!homes.join("ada/.config/saule/wm.conf").exists());
        assert_eq!(
            fs::read_to_string(homes.join("display/.config/saule/wm.conf")).unwrap(),
            "wallpaper"
        );
        fs::remove_dir_all(homes).unwrap();
    }

    #[test]
    fn a_home_shared_under_the_session_s_name_becomes_the_person_s() {
        let (homes, me) = homes("unnamed");
        put(homes.join("display/Pictures/shot.png"), "png");
        put(homes.join("display/.config/saule/wm.conf"), "dock");

        assert!(settle_in(&homes, "user", "display", me, |_| {}));
        assert!(homes.join("user/Pictures/shot.png").is_file());
        assert!(!homes.join("display/Pictures").exists());
        assert_eq!(
            fs::read_to_string(homes.join("display/.config/saule/wm.conf")).unwrap(),
            "dock"
        );
        fs::remove_dir_all(homes).unwrap();
    }

    #[test]
    fn homes_that_were_never_shared_are_left_alone() {
        let (homes, me) = homes("new");
        let not_me = me + 1;
        // A new machine: the person's home is made, and nothing moved.
        assert!(!settle_in(&homes, "ada", "display", not_me, |_| panic!()));
        assert!(homes.join("ada").is_dir());
        // The window manager has kept its settings since; the person's
        // home is there, and theirs.
        put(homes.join("display/.config/saule/wm.conf"), "dock");
        put(homes.join("ada/notes.txt"), "mine");
        assert!(!settle_in(&homes, "ada", "display", not_me, |_| panic!()));
        assert!(homes.join("display/.config/saule/wm.conf").is_file());
        assert!(homes.join("ada/notes.txt").is_file());
        fs::remove_dir_all(homes).unwrap();
    }

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/sh\n\
                          display:x:100:100:display server:/home/display:/usr/bin/sh\n";
    const GROUP: &str = "root:x:0:\nvideo:x:44:display\ninput:x:45:other,display\ndisplay:x:100:\n";

    #[test]
    fn the_account_s_home_is_the_one_on_the_disk() {
        let home = Path::new("/data/home/display");
        let now = with_home(PASSWD, "display", home).unwrap();
        assert_eq!(now, PASSWD.replace("/home/display", "/data/home/display"));
        assert_eq!(with_home(&now, "display", home), None, "already");
        assert_eq!(with_home(PASSWD, "nobody", home), None);
    }

    #[test]
    fn the_account_takes_the_person_s_name_and_keeps_its_numbers() {
        assert_eq!(
            renamed_in_passwd(PASSWD, "display", "ada", "Ada: Lovelace, Countess").as_deref(),
            Some(
                "root:x:0:0:root:/root:/bin/sh\n\
                 ada:x:100:100:Ada Lovelace Countess:/home/ada:/usr/bin/sh\n"
            )
        );
        assert_eq!(
            renamed_in_group(GROUP, "display", "ada"),
            "root:x:0:\nvideo:x:44:ada\ninput:x:45:other,ada\nada:x:100:\n"
        );
    }

    #[test]
    fn a_name_another_account_has_is_not_taken() {
        assert_eq!(renamed_in_passwd(PASSWD, "display", "root", "Ada"), None);
        assert_eq!(renamed_in_passwd(PASSWD, "nobody", "ada", "Ada"), None);
    }

    #[test]
    fn a_short_name_is_small_letters_digits_and_a_few_marks() {
        assert!(valid("ada"));
        assert!(valid("ada-l_2"));
        assert!(!valid(""));
        assert!(!valid("Ada"));
        assert!(!valid("2ada"));
        assert!(!valid("ada lovelace"));
        assert!(!valid("../etc"));
        assert!(!valid(&"a".repeat(33)));
    }

    #[test]
    fn a_full_name_run_together_is_a_short_one() {
        assert_eq!(short_from("Ada Lovelace").as_deref(), Some("adalovelace"));
        assert_eq!(
            short_from("  Jean-Luc O'Neil 3rd ").as_deref(),
            Some("jeanluconeil3rd")
        );
        assert_eq!(short_from("42 Ada").as_deref(), Some("ada"));
        // Letters with marks are the letters; a name with nothing an
        // account's can be made of is none.
        assert_eq!(
            short_from("Ąžuolas Šarūnas").as_deref(),
            Some("azuolassarunas")
        );
        assert_eq!(short_from("Zoë Müller").as_deref(), Some("zoemuller"));
        assert_eq!(short_from("李雷"), None);
        assert_eq!(short_from(""), None);
    }
}

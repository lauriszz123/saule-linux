//! The programs installed after the system was (`pkg`, and the ones the
//! stick or an update brings): kept on the data disk, not in memory, and
//! laid over the system's own where programs expect to find them.
//!
//!   /data/system/usr   over /usr (an overlay: what is installed is seen
//!                      there, the system's own where nothing is)
//!   /data/system/etc   each thing in it linked into /etc, where nothing of
//!                      the system's own is: init writes /etc afresh at
//!                      every start, and an overlay would put last start's
//!                      copy over this one's
//!
//! And each command installed is linked into /bin and /sbin too, where
//! nothing is, as a `#!/bin/bash` at the top of a script expects: after
//! the system's own programs from the disk it started from are, so that
//! theirs come first.
//!
//! The command-line tools the system comes with are put there by the
//! installer, copied from the stick, which carries them unpacked
//! (`tools/`, scripts/mktools.sh); what is missing after an update is
//! fetched by the system's service (saule-system's tools.rs).
//!
//! Started from the stick, with no data disk, the stick's own `tools/` is
//! laid under /usr instead (`attach_medium`): read from the stick as they
//! are run, kept nowhere, what is written in /usr is in memory.

use std::ffi::CString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::log;

pub const ROOT: &str = "/data/system";

/// Lay what is installed over the system. Never fails: anything wrong is
/// logged and the system runs with its own programs alone.
pub fn attach() {
    let root = Path::new(ROOT);
    for dir in ["usr", "etc", "opt", "var/lib/pkg", ".work/usr"] {
        if let Err(error) = fs::create_dir_all(root.join(dir)) {
            log::warn(&format!("software: could not make {ROOT}/{dir}: {error}"));
            return;
        }
    }
    // The system's own /usr, still reachable here once the installed
    // programs are laid over it, for `let_go_of_shadowed`.
    let system = Path::new(SYSTEM_USR);
    let held = fs::create_dir_all(system).is_ok() && bind(Path::new("/usr"), system).is_ok();
    if let Err(error) = overlay("/usr", "/usr", &root.join("usr"), &root.join(".work/usr")) {
        log::warn(&format!(
            "software: could not lay {ROOT}/usr over /usr: {error}"
        ));
        if held {
            let_go_of(system);
        }
        return;
    }
    if held {
        let installed = root.join("usr");
        crate::standing::in_background("shadowed", move || {
            let system = Path::new(SYSTEM_USR);
            let bytes = let_go_of_shadowed(system, &installed);
            let_go_of(system);
            if bytes > 0 {
                log::info(&format!(
                    "software: {} MB of the system's /usr let go of, the installed programs having their own",
                    (bytes + (1 << 19)) >> 20
                ));
            }
        });
    }
    // Where makers' instructions have the address of their archive and its
    // key written (pkg reads the first): on the disk, so that they stay.
    let _ = fs::create_dir_all(root.join("etc/apt/sources.list.d"));
    let _ = fs::create_dir_all("/usr/share/keyrings");
    let _ = place_missing(&root.join("etc"), Path::new("/etc"));
    let _ = place_missing(&root.join("opt"), Path::new("/opt"));
    // What the programs keep (man's index of its pages, …): /var is in
    // memory too.
    for kept in ["var/lib", "var/cache"] {
        let _ = fs::create_dir_all(root.join(kept));
        link_missing(&root.join(kept), &Path::new("/").join(kept));
    }
    setuid_over(Path::new(SETUID), Path::new("/usr/bin"));
    restore_accounts(&root.join("etc/accounts"), Path::new("/etc/passwd"));
    restore_accounts(&root.join("etc/accounts.group"), Path::new("/etc/group"));
    log::info("software: the installed programs are over /usr");
}

/// The system's own setuid programs (scripts/mkinitramfs.sh): the data
/// disk is mounted without setuid, so the tools' copies of them in /usr/bin
/// cannot do what they are for (fusermount3: "mount failed: Operation not
/// permitted", and Flatpak apps have no document portal).
const SETUID: &str = "/bin";
const SETUID_PROGRAMS: &[&str] = &["fusermount3"];

/// Each of `SETUID_PROGRAMS` in `own` put over the installed copy in `bin`
/// (a bind mount, which keeps the root's setuid), where programs look for
/// it first. Where nothing is installed under that name, the system's own
/// is found through PATH.
fn setuid_over(own: &Path, bin: &Path) {
    for name in SETUID_PROGRAMS {
        let (from, at) = (own.join(name), bin.join(name));
        if !from.is_file() || !at.is_file() {
            continue;
        }
        if let Err(error) = bind(&from, &at) {
            log::warn(&format!("software: could not put {} over {}: {error}", from.display(), at.display()));
        }
    }
}

/// Where the system's own /usr is seen while the installed programs are
/// laid over it, for as long as `let_go_of_shadowed` takes.
const SYSTEM_USR: &str = "/run/saule/system-usr";

/// Delete each file of the system's own /usr (seen at `system`) that the
/// installed programs (`installed`, laid over it) have one of their own
/// for, under the same name: the overlay shows theirs, and the system's is
/// never read again, but /usr is in memory, and holds it all the same.
/// The tools bring a C library, OpenSSL, GLib and the rest the system
/// came with: some 24 MB, a fortieth of the netbook's memory. The bytes
/// freed.
///
/// Only on the data disk, which stays: a stick's tools may leave, and
/// with them every library they brought, which the system then has to
/// have of its own (`detach_medium`). A package removed later takes the
/// system's file with its own until the next start.
fn let_go_of_shadowed(system: &Path, installed: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(system) else {
        return 0;
    };
    let mut bytes = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let theirs = installed.join(entry.file_name());
        let Ok(their_kind) = fs::symlink_metadata(&theirs).map(|m| m.file_type()) else {
            continue;
        };
        if kind.is_dir() {
            if their_kind.is_dir() {
                bytes += let_go_of_shadowed(&entry.path(), &theirs);
            }
        } else if !their_kind.is_dir() {
            let size = entry.metadata().map(|m| if kind.is_file() { m.len() } else { 0 });
            if fs::remove_file(entry.path()).is_ok() {
                bytes += size.unwrap_or(0);
            }
        }
    }
    bytes
}

/// Unmount what `bind` mounted at `at`, and remove the folder.
fn let_go_of(at: &Path) {
    use std::os::unix::ffi::OsStrExt;
    if let Ok(target) = CString::new(at.as_os_str().as_bytes()) {
        // SAFETY: a NUL-terminated path.
        unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
    }
    let _ = fs::remove_dir(at);
}

/// Where a stick keeps the tools, unpacked, laid out as `ROOT` is.
const MEDIUM_TOOLS: &str = "tools";

/// Where what is written in /usr goes when the stick's tools are under it.
const MEDIUM_UPPER: &str = "/run/saule/tools";

/// Started from the stick: its tools under /usr, read from it, with what
/// is written there kept in memory; their settings, commands and
/// libraries where they are looked for. Nothing when the stick has none,
/// or a data disk is there (`attach` is for that).
pub fn attach_medium() {
    let tools = Path::new(crate::disk::MOUNT).join(MEDIUM_TOOLS);
    if crate::storage::mounted() || !tools.join("usr").is_dir() {
        return;
    }
    let upper = Path::new(MEDIUM_UPPER);
    for dir in ["usr", ".work"] {
        if let Err(error) = fs::create_dir_all(upper.join(dir)) {
            log::warn(&format!(
                "software: could not make {MEDIUM_UPPER}/{dir}: {error}"
            ));
            return;
        }
    }
    // The system's own /usr first, the stick's under it: where both have a
    // file (the C library, and the rest the tools bring their own of), the
    // system's in memory is the one seen. With the stick's first, every
    // program, the window manager too, ran on libraries read from the
    // stick, and when the stick left the USB bus (the HP Mini's did, two
    // minutes in) the window manager died the next time it touched a page
    // of them (SIGBUS), and every app with it.
    let lowers = format!("/usr:{}", tools.join("usr").display());
    if let Err(error) = overlay("/usr", &lowers, &upper.join("usr"), &upper.join(".work")) {
        log::warn(&format!(
            "software: could not lay the stick's tools under /usr: {error}"
        ));
        return;
    }
    let mut placed = vec![PathBuf::from("/usr")];
    placed.extend(place_missing(&tools.join("etc"), Path::new("/etc")));
    placed.extend(place_missing(&tools.join("opt"), Path::new("/opt")));
    if let Ok(mut medium) = MEDIUM.lock() {
        *medium = placed;
    }
    for kept in ["var/lib", "var/cache"] {
        link_missing(&tools.join(kept), &Path::new("/").join(kept));
    }
    for (from, into) in [("usr/bin", "/bin"), ("usr/sbin", "/sbin")] {
        link_commands(&tools.join(from), &Path::new("/").join(from), Path::new(into));
    }
    // The stick's own cache, where it has one; read from the stick, as
    // the tools are.
    let made = tools.join("etc/ld.so.cache");
    libraries(&if made.exists() { made } else { upper.join("ld.so.cache") });
    log::info("software: the stick's tools are under /usr");
}

/// What `attach_medium` mounted from the stick: /usr first, then the
/// folders in /etc and /opt.
static MEDIUM: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The stick has gone (`disk.rs`): what was mounted from it let go of, so
/// /usr is the system's own again and everything in it can be read,
/// where a layer of a stick that is not there made every look in /usr
/// fail, the system's own libraries' too, and no app could start. The
/// tools come back with the stick (`attach_medium` again). What is
/// written in /usr meanwhile is kept for then.
pub fn detach_medium() {
    let placed = MEDIUM
        .lock()
        .map(|mut m| std::mem::take(&mut *m))
        .unwrap_or_default();
    if placed.is_empty() {
        return;
    }
    for at in placed.iter().rev() {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(target) = CString::new(at.as_os_str().as_bytes()) {
            // SAFETY: a NUL-terminated path.
            unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
        }
        // A folder made in /etc for a mount: gone with it, so that the
        // next time it is made and mounted again.
        if at != Path::new("/usr") {
            let _ = fs::remove_dir(at);
        }
    }
    log::warn("software: the stick's tools are gone with it, until it is back");
}

/// The accounts made with `adduser` (system/accounts.sh), kept on the
/// data disk, put back in `into` (/etc/passwd, /etc/group), which is in
/// memory: each line whose name is not there already. None may take
/// root's user or group number.
fn restore_accounts(kept: &Path, into: &Path) {
    let Ok(lines) = fs::read_to_string(kept) else {
        return;
    };
    let mut have = fs::read_to_string(into).unwrap_or_default();
    let names: Vec<String> = have
        .lines()
        .filter_map(|l| l.split(':').next())
        .map(String::from)
        .collect();
    let mut added = false;
    for line in lines.lines() {
        let fields: Vec<&str> = line.split(':').collect();
        let safe = fields.len() >= 3
            && !fields[0].is_empty()
            && fields
                .get(2)
                .is_some_and(|id| id.parse::<u32>().is_ok_and(|n| n >= 1001))
            && fields
                .get(3)
                .is_none_or(|id| id.is_empty() || id.parse::<u32>().is_ok_and(|n| n >= 1001));
        if safe && !names.iter().any(|n| n == fields[0]) {
            if !have.ends_with('\n') && !have.is_empty() {
                have.push('\n');
            }
            have.push_str(line);
            have.push('\n');
            added = true;
        }
    }
    if added {
        let _ = fs::write(into, have);
    }
}

/// After the system's own programs are in /bin: the installed commands
/// linked in beside them, and the libraries and language they need.
pub fn settle() {
    // The packages a stick left (var/cache/pkg/incoming) are installed by
    // the system's service, in the background (saule-system's tools.rs):
    // here they would keep the screen dark for minutes.
    let root = Path::new(ROOT);
    for (from, into) in [("usr/bin", "/bin"), ("usr/sbin", "/sbin")] {
        link_commands(&root.join(from), &Path::new("/").join(from), Path::new(into));
    }
    libraries(&root.join("etc/ld.so.cache"));
    // Only the person's shell asks for it, and it takes most of a minute
    // on the netbook the first time: the screen does not wait for it.
    crate::standing::in_background("locale", locale);
}

/// The shell a terminal opens: zsh once it is installed, else the
/// system's own.
pub fn shell() -> &'static str {
    if Path::new("/bin/zsh").exists() {
        "/bin/zsh"
    } else {
        "/bin/sh"
    }
}

/// The settings the person's home starts with, from the disk the system
/// started from (`disk/<version>/share/skel`: the zsh, Neovim, tmux,
/// starship and git settings, and the terminal's font): each copied where
/// nothing is yet, never over what is there, and made theirs. Then the
/// links `share/skel-links` lists (a line each, the link and where it
/// points, a tab between: `.zshrc` to the settings' own folder's zshrc),
/// where nothing is.
pub fn seed_home(person: &crate::account::Account, home: &Path) {
    let version = fs::read_to_string("/etc/saule-release").unwrap_or_default();
    let share = Path::new(crate::disk::MOUNT)
        .join("disk")
        .join(version.trim())
        .join("share");
    let skel = share.join("skel");
    if !skel.is_dir() || home == Path::new("/") || !home.is_dir() {
        return;
    }
    let links = fs::read_to_string(share.join("skel-links")).unwrap_or_default();
    // A folder of the home may be a link by now, put there by an app: no
    // further than the person could go themselves.
    let reach = crate::account::Reach::of(person.uid, person.gid);
    let mut made = copy_missing(&skel, home, person.uid, person.gid);
    made += make_links(&links, home, person.uid, person.gid);
    drop(reach);
    if made > 0 {
        log::info(&format!(
            "software: {made} of the settings put in {}",
            home.display()
        ));
    }
}

/// `seed_home`, the first time only: for a home in memory, which the
/// launcher makes when the first app starts.
pub fn seed_home_once(person: &crate::account::Account, home: &Path) {
    static SEEDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SEEDED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        seed_home(person, home);
    }
}

/// The links `list` names, in `home`, where nothing is: how many.
fn make_links(list: &str, home: &Path, uid: u32, gid: u32) -> usize {
    let mut made = 0;
    for line in list.lines() {
        let Some((at, to)) = line.split_once('\t') else {
            continue;
        };
        // Only within the home.
        if at.starts_with('/') || at.split('/').any(|part| part == "..") {
            continue;
        }
        let place = home.join(at);
        if fs::symlink_metadata(&place).is_ok() {
            continue;
        }
        // Each folder on the way that is not there yet (`.config`, then
        // `.config/tmux`), made and made theirs.
        let mut folder = home.to_path_buf();
        for part in Path::new(at)
            .parent()
            .into_iter()
            .flat_map(|p| p.components())
        {
            folder.push(part);
            if fs::symlink_metadata(&folder).is_err() && fs::create_dir(&folder).is_ok() {
                own(&folder, uid, gid);
            }
        }
        if symlink(to, &place).is_ok() {
            own(&place, uid, gid);
            made += 1;
        }
    }
    made
}

/// Everything under `from` that `into` does not have, copied into it:
/// files with their modes, links as links, folders made; each owned by
/// `uid` and `gid`. How many were.
fn copy_missing(from: &Path, into: &Path, uid: u32, gid: u32) -> usize {
    let Ok(entries) = fs::read_dir(from) else {
        return 0;
    };
    let mut copied = 0;
    for entry in entries.flatten() {
        let source = entry.path();
        let target = into.join(entry.file_name());
        let Ok(meta) = fs::symlink_metadata(&source) else {
            continue;
        };
        if meta.is_dir() {
            if fs::symlink_metadata(&target).is_err() {
                if fs::create_dir_all(&target).is_err() {
                    continue;
                }
                own(&target, uid, gid);
            }
            if fs::metadata(&target).is_ok_and(|m| m.is_dir()) {
                copied += copy_missing(&source, &target, uid, gid);
            }
            continue;
        }
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        let done = if meta.file_type().is_symlink() {
            fs::read_link(&source).and_then(|to| symlink(to, &target))
        } else {
            fs::copy(&source, &target).map(|_| ())
        };
        if done.is_ok() {
            own(&target, uid, gid);
            copied += 1;
        }
    }
    copied
}

fn own(path: &Path, uid: u32, gid: u32) {
    if let Ok(c) = CString::new(path.as_os_str().as_encoded_bytes()) {
        // SAFETY: a NUL-terminated path that outlives the call.
        unsafe { libc::lchown(c.as_ptr(), uid, gid) };
    }
}

/// The language the person's settings ask for (en_US.UTF-8, as their
/// zsh settings have it), made from the `locales` package once it is
/// installed: the system itself has only C.UTF-8.
fn locale() {
    let made = Path::new("/usr/lib/locale/locale-archive");
    let localedef = Path::new("/usr/bin/localedef");
    if made.exists() || !localedef.exists() || !Path::new("/usr/share/i18n/locales/en_US").exists()
    {
        return;
    }
    log::info("software: making the en_US.UTF-8 locale, once");
    let _ = crate::children::status(
        Command::new(localedef).args(["-i", "en_US", "-f", "UTF-8", "en_US.UTF-8"]),
    );
}

/// The loader's cache of where the installed libraries are: the one the
/// tools came with (scripts/mktools.sh makes it as the image is built), or
/// where there is none, one made in the background. Nothing waits for it:
/// every library the tools bring is in /usr/lib/x86_64-linux-gnu, where
/// the loader looks anyway when it has no cache, and only finds it more
/// slowly. Made here, ldconfig kept the netbook's screen dark for half a
/// minute at the first start after an install.
fn libraries(cache: &Path) {
    if fs::symlink_metadata("/etc/ld.so.cache").is_err() {
        let _ = symlink(cache, "/etc/ld.so.cache");
    }
    if cache.exists() {
        return;
    }
    let cache = cache.to_path_buf();
    crate::standing::in_background("libraries", move || {
        for tool in ["/usr/sbin/ldconfig.real", "/usr/sbin/ldconfig"] {
            if Path::new(tool).exists() {
                // `-X`: the links the packages came with stay as they are;
                // making them anew is most of ldconfig's time, all of it
                // writes to the disk.
                let _ =
                    crate::children::status(Command::new(tool).arg("-X").arg("-C").arg(&cache));
                break;
            }
        }
    });
}

/// `lower` (folders, `:` between, the first over the rest) with `upper`
/// over it, at `target`. Without set-uid and device
/// files: what is installed (Ubuntu's `su`, `mount`, …) is never more
/// than who runs it, so sudo, in the system's own /bin, is the one way to
/// root.
fn overlay(target: &str, lower: &str, upper: &Path, work: &Path) -> std::io::Result<()> {
    let options = format!(
        "lowerdir={lower},upperdir={},workdir={}",
        upper.display(),
        work.display()
    );
    let source = CString::new("overlay")?;
    let target = CString::new(target)?;
    let fstype = CString::new("overlay")?;
    let data = CString::new(options)?;
    // SAFETY: NUL-terminated strings that outlive the call.
    let result = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            libc::MS_NOSUID | libc::MS_NODEV,
            data.as_ptr().cast(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// A link in `into` to each thing in `from` whose name is not taken there.
/// As `link_missing`, but a folder is mounted where it is put (bound),
/// and those are returned,
/// not linked: a sandbox that takes `/etc/fonts` into itself (WebKit's
/// bubblewrap) takes the folder then, where a link would point at
/// `/data/…`, which is not in the sandbox, and lead nowhere: its pages had
/// no fonts' settings, and no certificates. A file stays a link.
fn place_missing(from: &Path, into: &Path) -> Vec<PathBuf> {
    let mut bound = Vec::new();
    let Ok(entries) = fs::read_dir(from) else {
        return bound;
    };
    let _ = fs::create_dir_all(into);
    for entry in entries.flatten() {
        let at = into.join(entry.file_name());
        if fs::symlink_metadata(&at).is_ok() {
            continue;
        }
        let source = entry.path();
        let folder = fs::symlink_metadata(&source).is_ok_and(|m| m.is_dir());
        if folder && fs::create_dir(&at).is_ok() {
            if bind(&source, &at).is_ok() {
                bound.push(at);
                continue;
            }
            let _ = fs::remove_dir(&at);
        }
        let _ = symlink(&source, &at);
    }
    bound
}

fn bind(from: &Path, at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let source = CString::new(from.as_os_str().as_bytes())?;
    let target = CString::new(at.as_os_str().as_bytes())?;
    // SAFETY: NUL-terminated paths that outlive the call.
    let result = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            std::ptr::null(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `/var/tmp`, which /var, in memory, has none of: where programs keep
/// what is too big for /tmp or has to outlast a start (Flatpak downloads
/// into it, and fails without it). On the data disk where there is one
/// (`data`), linked from /var/tmp; in memory otherwise. Open to every
/// account, each keeping to its own files, as /tmp is.
pub fn place_var_tmp(data: Option<&Path>, var: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let at = var.join("tmp");
    let folder = match data {
        Some(data) => data.join("var/tmp"),
        None => at.clone(),
    };
    if let Err(error) = fs::create_dir_all(&folder) {
        log::warn(&format!("software: could not make {}: {error}", folder.display()));
        return;
    }
    let _ = fs::set_permissions(&folder, fs::Permissions::from_mode(0o1777));
    if folder != at && fs::symlink_metadata(&at).is_err() {
        let _ = fs::create_dir_all(var);
        if let Err(error) = symlink(&folder, &at) {
            log::warn(&format!("software: could not link {}: {error}", at.display()));
        }
    }
}

/// The commands in `from` linked in `into`, to where they are `seen`, as
/// pkg links them. Linked to where they are kept on the disk, LibreOffice,
/// which looks for its parts beside itself, found them in two places and
/// ended as it opened: on the day it was installed it worked, after the
/// next start no more.
fn link_commands(from: &Path, seen: &Path, into: &Path) {
    use std::os::unix::fs::FileTypeExt;
    for entry in fs::read_dir(from).into_iter().flatten().flatten() {
        // The mark of a file taken away, where the system has one below.
        if entry.file_type().is_ok_and(|kind| kind.is_char_device()) {
            continue;
        }
        let (at, shown) = (into.join(entry.file_name()), seen.join(entry.file_name()));
        if fs::symlink_metadata(&at).is_err() {
            let there = fs::symlink_metadata(&shown).is_ok();
            let _ = symlink(if there { shown } else { entry.path() }, &at);
        }
    }
}

pub fn link_missing(from: &Path, into: &Path) {
    let Ok(entries) = fs::read_dir(from) else {
        return;
    };
    let _ = fs::create_dir_all(into);
    for entry in entries.flatten() {
        let at = into.join(entry.file_name());
        if fs::symlink_metadata(&at).is_err() {
            let _ = symlink(entry.path(), &at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn var_tmp_is_on_the_data_disk_or_else_in_memory() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("saule-var-tmp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let data = base.join("data");
        let var = base.join("var");
        place_var_tmp(Some(&data), &var);
        let linked = fs::read_link(var.join("tmp")).unwrap();
        assert_eq!(linked, data.join("var/tmp"));
        let mode = fs::metadata(&linked).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o1777);

        let memory = base.join("memory");
        place_var_tmp(None, &memory);
        let made = fs::symlink_metadata(memory.join("tmp")).unwrap();
        assert!(made.is_dir());
        assert_eq!(made.permissions().mode() & 0o7777, 0o1777);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_command_is_linked_to_where_it_is_seen() {
        let base = std::env::temp_dir().join(format!("saule-commands-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (kept, seen, bin) = (base.join("kept"), base.join("seen"), base.join("bin"));
        for folder in [&kept, &seen, &bin] {
            fs::create_dir_all(folder).unwrap();
        }
        for file in [kept.join("soffice"), kept.join("alone"), kept.join("ls"), seen.join("soffice"), bin.join("ls")] {
            fs::write(file, "").unwrap();
        }
        link_commands(&kept, &seen, &bin);
        assert_eq!(fs::read_link(bin.join("soffice")).unwrap(), seen.join("soffice"));
        // Nothing laid over /usr: where it is kept is all there is.
        assert_eq!(fs::read_link(bin.join("alone")).unwrap(), kept.join("alone"));
        // The system's own stays.
        assert!(!fs::symlink_metadata(bin.join("ls")).unwrap().is_symlink());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_what_the_installed_programs_have_too_is_let_go_of() {
        let base = std::env::temp_dir().join(format!("saule-shadowed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let system = base.join("system");
        let installed = base.join("installed");
        let lib = "lib/x86_64-linux-gnu";
        fs::create_dir_all(system.join(lib)).unwrap();
        fs::create_dir_all(system.join("share/saule")).unwrap();
        fs::create_dir_all(installed.join(lib)).unwrap();
        fs::write(system.join(lib).join("libc.so.6"), [0u8; 100]).unwrap();
        fs::write(system.join(lib).join("libsaule.so"), [0u8; 7]).unwrap();
        fs::write(system.join("share/saule/wallpaper.jpg"), [0u8; 9]).unwrap();
        fs::write(installed.join(lib).join("libc.so.6"), [1u8; 50]).unwrap();
        // A folder of theirs where the system has a file: theirs is a
        // folder, the system's file is shown nowhere and kept all the same.
        fs::write(system.join("share/x"), [0u8; 3]).unwrap();
        fs::create_dir_all(installed.join("share/x")).unwrap();

        assert_eq!(let_go_of_shadowed(&system, &installed), 100);
        assert!(!system.join(lib).join("libc.so.6").exists());
        assert!(system.join(lib).join("libsaule.so").exists());
        assert!(system.join("share/saule/wallpaper.jpg").exists());
        assert!(system.join("share/x").exists());
        assert!(installed.join(lib).join("libc.so.6").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_names_not_taken_are_linked() {
        let base = std::env::temp_dir().join(format!("saule-software-{}", std::process::id()));
        let from = base.join("from");
        let into = base.join("into");
        fs::create_dir_all(&from).unwrap();
        fs::create_dir_all(&into).unwrap();
        fs::write(from.join("zsh"), "").unwrap();
        fs::write(from.join("sh"), "new").unwrap();
        fs::write(into.join("sh"), "old").unwrap();
        link_missing(&from, &into);
        assert_eq!(fs::read_link(into.join("zsh")).unwrap(), from.join("zsh"));
        assert_eq!(fs::read_to_string(into.join("sh")).unwrap(), "old");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn settings_are_copied_only_where_there_are_none() {
        let base = std::env::temp_dir().join(format!("saule-skel-{}", std::process::id()));
        let skel = base.join("skel");
        let home = base.join("home");
        fs::create_dir_all(skel.join(".config/nvim/lua")).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::write(skel.join(".zshrc"), "new").unwrap();
        fs::write(skel.join(".config/nvim/lua/init.lua"), "x").unwrap();
        symlink("lua/init.lua", skel.join(".config/nvim/init.lua")).unwrap();
        fs::write(home.join(".zshrc"), "mine").unwrap();
        // SAFETY: plain system calls.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let copied = copy_missing(&skel, &home, uid, gid);
        assert_eq!(copied, 2);
        assert_eq!(fs::read_to_string(home.join(".zshrc")).unwrap(), "mine");
        assert_eq!(
            fs::read_to_string(home.join(".config/nvim/lua/init.lua")).unwrap(),
            "x"
        );
        assert_eq!(
            fs::read_link(home.join(".config/nvim/init.lua")).unwrap(),
            Path::new("lua/init.lua")
        );
        assert_eq!(copy_missing(&skel, &home, uid, gid), 0);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn kept_accounts_are_put_back_but_never_as_root() {
        let base = std::env::temp_dir().join(format!("saule-accounts-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let (kept, passwd) = (base.join("accounts"), base.join("passwd"));
        fs::write(
            &passwd,
            "root:x:0:0:root:/root:/bin/sh\nada:x:1000:1000:Ada:/data/home/ada:/bin/sh\n",
        )
        .unwrap();
        fs::write(
            &kept,
            "bob:x:1001:1001:bob:/data/home/bob:/bin/zsh\nevil:x:0:0:evil:/root:/bin/sh\nada:x:1002:1002::/x:/bin/sh\n",
        )
        .unwrap();
        restore_accounts(&kept, &passwd);
        restore_accounts(&kept, &passwd);
        let now = fs::read_to_string(&passwd).unwrap();
        let named = |name: &str| {
            now.lines()
                .filter(|l| l.starts_with(&format!("{name}:")))
                .count()
        };
        assert_eq!(named("bob"), 1);
        assert_eq!(named("evil"), 0);
        assert_eq!(named("ada"), 1);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn listed_links_are_made_in_the_home_and_nowhere_else() {
        let home = std::env::temp_dir().join(format!("saule-links-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        fs::write(home.join(".gitconfig"), "mine").unwrap();
        // SAFETY: plain system calls.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        let list = ".zshrc\tconfig/zsh/zshrc\n.config/nvim\t../config/nvim\n.gitconfig\tconfig/git/gitconfig\n../escape\tx\n/etc/passwd\tx\n";
        assert_eq!(make_links(list, &home, uid, gid), 2);
        assert!(
            make_links(
                ".config/tmux/tmux.conf\t../../config/tmux.conf\n",
                &home,
                uid,
                gid
            ) == 1
        );
        assert!(home.join(".config/tmux").is_dir());
        assert_eq!(
            fs::read_link(home.join(".zshrc")).unwrap(),
            Path::new("config/zsh/zshrc")
        );
        assert_eq!(
            fs::read_link(home.join(".config/nvim")).unwrap(),
            Path::new("../config/nvim")
        );
        assert_eq!(fs::read_to_string(home.join(".gitconfig")).unwrap(), "mine");
        let _ = fs::remove_dir_all(&home);
    }
}

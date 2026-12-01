//! Out of rootfs, into a tmpfs of the system's own: the first thing init
//! does.
//!
//! The kernel unpacks the system (the initramfs, and on a stick the
//! installer and a driver pack) into rootfs, the file system every other
//! mount hangs from. Saule Linux runs from memory and never leaves it for a
//! disk; but `pivot_root`, which a sandbox (bubblewrap: WebKit's, Flatpak's)
//! makes each sandboxed process's root with, is never allowed from rootfs:
//! it fails, "Invalid argument", and a browser does not start.
//!
//! So everything is copied into a tmpfs (files with their modes and
//! owners, links, device nodes, hard links as hard links), rootfs is
//! emptied, the tmpfs is moved over `/`, and init starts itself again
//! there, still process 1 (`switch_root`'s way). The second time it finds
//! itself moved ([`MOVED`]) and goes on as before.
//!
//! The copy is whole before anything is taken away: a copy that fails is
//! let go of, and the system starts from rootfs as it always did, only
//! without sandboxes.

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Where the tmpfs is made, in rootfs, before it is moved over `/`.
const STAGE: &str = "/.saule-root";

/// What init is told, started again, that it has been moved: how it went,
/// for the log.
pub const MOVED: &str = "SAULE_INIT_MOVED";

/// Leave rootfs, if this is still it, and start init again in the tmpfs.
/// Returns only where that was not done (done already, or it failed), with
/// what is to be said of it once there is somewhere to say it: nothing is
/// mounted yet, `/run` for the log included.
pub fn leave() -> Option<String> {
    if let Some(said) = std::env::var_os(MOVED) {
        // SAFETY: the first thing init does, before any thread.
        unsafe { std::env::remove_var(MOVED) };
        return Some(said.to_string_lossy().into_owned());
    }
    let started = Instant::now();
    let stage = Path::new(STAGE);
    if let Err(error) = fs::create_dir_all(stage).and_then(|_| mount_tmpfs(stage)) {
        return Some(format!(
            "root: no tmpfs to move into ({error}); staying in rootfs"
        ));
    }
    let mut copy = Copy::default();
    if let Err(error) = copy.tree(Path::new("/"), stage) {
        let _ = unmount(stage);
        let _ = fs::remove_dir(stage);
        return Some(format!(
            "root: the copy failed ({error}); staying in rootfs"
        ));
    }
    // Rootfs emptied: what is in it is memory, and the copy has it now.
    empty(Path::new("/"), stage);
    if let Err(error) = switch(stage) {
        // Nothing to go back to: rootfs is empty. Said, and init carries
        // on from where it is, which cannot be.
        return Some(format!("root: could not move over / ({error})"));
    }
    let said = format!(
        "root: {} files, {} MB, moved into a tmpfs in {} ms",
        copy.files,
        copy.bytes >> 20,
        started.elapsed().as_millis()
    );
    Some(restart(&said))
}

fn mount_tmpfs(at: &Path) -> std::io::Result<()> {
    let source = CString::new("saule-root")?;
    let target = CString::new(at.as_os_str().as_bytes())?;
    let fstype = CString::new("tmpfs")?;
    // As much of memory as rootfs could take: what is written in `/` later
    // (/etc, /var) is small, and memory for it is taken only as it is.
    let options = CString::new("mode=0755,size=90%")?;
    // SAFETY: NUL-terminated strings that outlive the call.
    let result = unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            0,
            options.as_ptr().cast(),
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn unmount(at: &Path) -> std::io::Result<()> {
    let target = CString::new(at.as_os_str().as_bytes())?;
    // SAFETY: a NUL-terminated path.
    if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Default)]
struct Copy {
    files: usize,
    bytes: u64,
    /// A file with several names, by its inode: where it was copied first.
    linked: HashMap<u64, PathBuf>,
}

impl Copy {
    /// Everything in `from` into `into`, but `into` itself where it is
    /// inside `from`.
    fn tree(&mut self, from: &Path, into: &Path) -> std::io::Result<()> {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let source = entry.path();
            if source == Path::new(STAGE) {
                continue;
            }
            let target = into.join(entry.file_name());
            let meta = fs::symlink_metadata(&source)?;
            let kind = meta.file_type();
            if kind.is_dir() {
                fs::create_dir(&target)?;
                self.tree(&source, &target)?;
            } else if kind.is_symlink() {
                std::os::unix::fs::symlink(fs::read_link(&source)?, &target)?;
            } else if kind.is_file() {
                if meta.nlink() > 1 {
                    if let Some(first) = self.linked.get(&meta.ino()) {
                        fs::hard_link(first, &target)?;
                        continue;
                    }
                    self.linked.insert(meta.ino(), target.clone());
                }
                fs::copy(&source, &target)?;
                self.bytes += meta.len();
            } else if kind.is_char_device()
                || kind.is_block_device()
                || kind.is_fifo()
                || kind.is_socket()
            {
                let path = CString::new(target.as_os_str().as_bytes())?;
                // SAFETY: a NUL-terminated path; the mode and device are the
                // source's own.
                if unsafe { libc::mknod(path.as_ptr(), meta.mode(), meta.rdev()) } != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            self.files += 1;
            // Owner, then mode (a change of owner clears set-uid): a link
            // itself, never what it points at.
            let path = CString::new(target.as_os_str().as_bytes())?;
            // SAFETY: a NUL-terminated path.
            if unsafe { libc::lchown(path.as_ptr(), meta.uid(), meta.gid()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if !kind.is_symlink() {
                fs::set_permissions(&target, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
            }
        }
        // The folder's own mode and owner, `/`'s too.
        let meta = fs::symlink_metadata(from)?;
        let path = CString::new(into.as_os_str().as_bytes())?;
        // SAFETY: a NUL-terminated path.
        unsafe { libc::lchown(path.as_ptr(), meta.uid(), meta.gid()) };
        fs::set_permissions(into, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
        Ok(())
    }
}

/// Take away everything in `folder` but `keep`, as far as it goes.
fn empty(folder: &Path, keep: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep {
            continue;
        }
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                empty(&path, keep);
                let _ = fs::remove_dir(&path);
            }
            Ok(_) => {
                let _ = fs::remove_file(&path);
            }
            Err(_) => {}
        }
    }
}

/// The tmpfs at `stage` made `/`.
fn switch(stage: &Path) -> std::io::Result<()> {
    let target = CString::new(stage.as_os_str().as_bytes())?;
    let root = CString::new("/")?;
    let here = CString::new(".")?;
    // SAFETY: NUL-terminated paths; plain system calls.
    unsafe {
        if libc::chdir(target.as_ptr()) != 0
            || libc::mount(
                here.as_ptr(),
                root.as_ptr(),
                std::ptr::null(),
                libc::MS_MOVE,
                std::ptr::null(),
            ) != 0
            || libc::chroot(here.as_ptr()) != 0
            || libc::chdir(root.as_ptr()) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Init again, from the new root, with what it was started with and what
/// it is to say: returns only if that could not be done, saying so.
fn restart(said: &str) -> String {
    let args: Vec<CString> = std::env::args_os()
        .filter_map(|a| CString::new(a.as_bytes()).ok())
        .collect();
    let mut env: Vec<CString> = std::env::vars_os()
        .filter_map(|(k, v)| {
            let mut pair = k.as_bytes().to_vec();
            pair.push(b'=');
            pair.extend_from_slice(v.as_bytes());
            CString::new(pair).ok()
        })
        .collect();
    env.push(CString::new(format!("{MOVED}={said}")).expect("no NUL"));
    let program = CString::new("/init").expect("no NUL");
    let mut argv: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
    if argv.is_empty() {
        argv.push(program.as_ptr());
    }
    argv.push(std::ptr::null());
    let mut envp: Vec<*const libc::c_char> = env.iter().map(|e| e.as_ptr()).collect();
    envp.push(std::ptr::null());
    // SAFETY: NUL-terminated arrays of NUL-terminated strings, alive across
    // the call, which only returns on failure.
    unsafe { libc::execve(program.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    format!(
        "root: could not start init again: {}",
        std::io::Error::last_os_error()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_copied_with_links_hard_links_and_modes() {
        let base = std::env::temp_dir().join(format!("saule-rootfs-{}", std::process::id()));
        let (from, into) = (base.join("from"), base.join("into"));
        fs::create_dir_all(from.join("bin")).unwrap();
        fs::create_dir_all(&into).unwrap();
        fs::write(from.join("bin/sudo"), b"root").unwrap();
        fs::set_permissions(from.join("bin/sudo"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::hard_link(from.join("bin/sudo"), from.join("bin/again")).unwrap();
        std::os::unix::fs::symlink("sudo", from.join("bin/link")).unwrap();
        let mut copy = Copy::default();
        copy.tree(&from, &into).unwrap();
        assert_eq!(fs::read(into.join("bin/sudo")).unwrap(), b"root");
        assert_eq!(
            fs::metadata(into.join("bin/sudo")).unwrap().mode() & 0o777,
            0o755
        );
        assert_eq!(
            fs::metadata(into.join("bin/sudo")).unwrap().ino(),
            fs::metadata(into.join("bin/again")).unwrap().ino()
        );
        assert_eq!(
            fs::read_link(into.join("bin/link")).unwrap(),
            Path::new("sudo")
        );
        empty(&from, &into);
        assert!(fs::read_dir(&from).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&base);
    }
}

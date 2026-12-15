//! An AppImage installed: unpacked into its own folder under APPIMAGES
//! (run from there it needs no FUSE and starts at once), its desktop
//! entry pointed at it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{shown_name, App, ENTRIES};

/// Where each AppImage is unpacked, a folder each.
pub(super) const APPIMAGES: &str = "/data/system/opt/appimages";
const UNSQUASH: &str = "/usr/bin/unsquashfs";

/// An AppImage unpacked into its own folder, its desktop entry pointed at
/// it: the image itself (a program that would unpack itself) never run
/// as root. Its filesystem starts where the ELF runtime before it ends.
pub(super) fn unpack_appimage(file: &Path) -> Result<App, String> {
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    let offset = elf_end(&bytes).ok_or("This isn't an AppImage.")?;
    if bytes.get(offset..offset + 4) != Some(b"hsqs") {
        return Err("This AppImage can't be opened.".into());
    }
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("app");
    let name: String = stem
        .split(['-', '_', '.'])
        .next()
        .unwrap_or(stem)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let name = if name.is_empty() {
        "app".to_string()
    } else {
        name
    };
    let folder = Path::new(APPIMAGES).join(&name);
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(APPIMAGES).map_err(|e| e.to_string())?;
    let status = Command::new(UNSQUASH)
        .args(["-no-xattrs", "-q", "-o", &offset.to_string(), "-d"])
        .arg(&folder)
        .arg(file)
        .stdout(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        let _ = fs::remove_dir_all(&folder);
        return Err("This AppImage can't be opened.".into());
    }
    let (entry_text, icon) =
        appimage_entry_text(&folder).ok_or("This AppImage has no app in it.")?;
    let shown = shown_name(&entry_text).unwrap_or_else(|| name.clone());
    let entry = appimage_entry(&name);
    let text = pointed(&entry_text, &folder, icon.as_deref());
    fs::create_dir_all(ENTRIES).map_err(|e| e.to_string())?;
    fs::write(Path::new(ENTRIES).join(format!("{entry}.desktop")), text)
        .map_err(|e| e.to_string())?;
    Ok(App {
        id: format!("appimage:{name}"),
        name: shown,
        entry,
    })
}

pub(super) fn appimage_entry(name: &str) -> String {
    format!("saule-appimage-{name}")
}

/// The AppImage's own desktop entry, at the top of it, and its icon.
fn appimage_entry_text(folder: &Path) -> Option<(String, Option<PathBuf>)> {
    let entry = fs::read_dir(folder)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "desktop"))?;
    // Read as root: only where it really is in the folder. The entry is
    // a link in most AppImages, and one made to point at a file only
    // root may read would have it copied where anyone can.
    let inside = folder.canonicalize().ok()?;
    let entry = entry
        .canonicalize()
        .ok()
        .filter(|real| real.starts_with(&inside))?;
    let text = fs::read_to_string(&entry).ok()?;
    let icon_name = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("Icon="))
        .map(str::trim);
    let icon = icon_name
        .and_then(|n| {
            ["png", "svg"]
                .iter()
                .map(|x| folder.join(format!("{n}.{x}")))
                .find(|p| p.is_file())
        })
        .or_else(|| Some(folder.join(".DirIcon")).filter(|p| p.exists()));
    Some((text, icon))
}

/// `text` with its program the unpacked AppRun (the arguments kept) and
/// its icon the file in the folder.
fn pointed(text: &str, folder: &Path, icon: Option<&Path>) -> String {
    let run = folder.join("AppRun");
    text.lines()
        .map(|line| {
            if let Some(exec) = line.strip_prefix("Exec=") {
                let args: Vec<&str> = exec.split_whitespace().skip(1).collect();
                let mut out = format!("Exec={}", run.display());
                for a in args {
                    out.push(' ');
                    out.push_str(a);
                }
                out
            } else if line.starts_with("TryExec=") {
                String::new()
            } else if let (Some(_), Some(icon)) = (line.strip_prefix("Icon="), icon) {
                format!("Icon={}", icon.display())
            } else {
                line.to_string()
            }
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Where a 64-bit ELF file's section headers end: the end of the runtime
/// an AppImage starts with.
fn elf_end(bytes: &[u8]) -> Option<usize> {
    if bytes.get(0..4)? != b"\x7fELF" || *bytes.get(4)? != 2 {
        return None;
    }
    let u64_at = |at: usize| Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?));
    let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let shoff = u64_at(0x28)? as usize;
    let shentsize = u16_at(0x3a)? as usize;
    let shnum = u16_at(0x3c)? as usize;
    Some(shoff + shentsize * shnum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_appimage_s_entry_runs_it_unpacked() {
        let text =
            "[Desktop Entry]\nName=Kdenlive\nExec=kdenlive %F\nTryExec=kdenlive\nIcon=kdenlive\n";
        let out = pointed(
            text,
            Path::new("/opt/k"),
            Some(Path::new("/opt/k/kdenlive.png")),
        );
        assert_eq!(
            out,
            "[Desktop Entry]\nName=Kdenlive\nExec=/opt/k/AppRun %F\nIcon=/opt/k/kdenlive.png\n"
        );
    }
}

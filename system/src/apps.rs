//! The apps installed from the App Store or from a file (a downloaded
//! `.deb` or AppImage), as root: installed, kept track of, and removed.
//! Each is one app, whatever it came as, listed by the display server on
//! the home screen and in Spotlight, and opened by the Wayland bridge
//! from its desktop entry.
//!
//! How it stands, in `apps`:
//!
//!   state idle | installing ID | removing ID | failed WHY
//!   doing STEP COUNT           while installing: the package of how many
//!   app\tID\tNAME\tENTRY       each app: `deb:PACKAGE` or
//!                              `appimage:NAME`, its name, and its desktop
//!                              entry (the file's name without `.desktop`)
//!
//! The requests:
//!
//!   apps install PACKAGE       an Ubuntu package, with what it needs
//!   apps file PASSWORD\tPATH   a downloaded `.deb` or `.AppImage`, the
//!                              person's password first (main.rs)
//!   apps remove ID             an app installed here, with what nothing
//!                              else needs
//!
//! Kept, a line an app (ID, name, entry, between tabs), in KEPT.

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::files;

const PKG: &str = "/bin/pkg";
const SYSTEM: &str = "/data/system";
const KEPT: &str = "/data/system/var/lib/saule/apps";
/// Where the desktop entries of what is installed are: /usr as it is
/// seen, whichever folder under it a package's files went to (the data
/// disk's /data/system/usr, or a stick's own, started from it).
const ENTRIES: &str = "/usr/share/applications";
/// A toolkit's library, the folder its platform plugins are in, and the
/// package with its Wayland one.
const TOOLKIT_PLUGINS: [(&str, &str, &str); 2] = [
    ("/usr/lib/x86_64-linux-gnu/libQt6Gui.so.6", "/usr/lib/x86_64-linux-gnu/qt6/plugins/platforms", "qt6-wayland"),
    ("/usr/lib/x86_64-linux-gnu/libQt5Gui.so.5", "/usr/lib/x86_64-linux-gnu/qt5/plugins/platforms", "qtwayland5"),
];

/// Whether the plugins folder has a Wayland one.
fn has_plugin(folder: &str) -> bool {
    fs::read_dir(folder).is_ok_and(|dir| {
        dir.filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with("libqwayland"))
    })
}

/// Where each AppImage is unpacked, a folder each: run from there, it
/// needs no FUSE and starts at once (`--appimage-extract-and-run` would
/// unpack it again each time).
const APPIMAGES: &str = "/data/system/opt/appimages";
const UNSQUASH: &str = "/usr/bin/unsquashfs";

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub entry: String,
}

#[derive(Default)]
struct Stands {
    state: String,
    doing: String,
    apps: Vec<App>,
}

#[derive(Clone)]
pub struct Apps(Arc<Mutex<Stands>>);

pub fn start() -> Apps {
    let apps = Apps(Arc::new(Mutex::new(Stands {
        state: "idle".into(),
        apps: kept(&fs::read_to_string(KEPT).unwrap_or_default()),
        ..Stands::default()
    })));
    apps.say();
    // Apps installed before their toolkit's Wayland plugin was added with
    // them (FCEUX, a Qt app, never opened): given it now, in the
    // background, as the network allows.
    let later = apps.clone();
    std::thread::spawn(move || {
        if later.0.lock().is_ok_and(|s| !s.apps.is_empty()) {
            later.add_plugins();
        }
    });
    apps
}

impl Apps {
    fn say(&self) {
        let Ok(stands) = self.0.lock() else {
            return;
        };
        let mut lines = vec![format!("state {}", stands.state)];
        if !stands.doing.is_empty() {
            lines.push(format!("doing {}", stands.doing));
        }
        for app in &stands.apps {
            lines.push(format!("app\t{}\t{}\t{}", app.id, app.name, app.entry));
        }
        drop(stands);
        files::say("apps", &lines);
    }

    fn set(&self, state: &str) {
        if let Ok(mut stands) = self.0.lock() {
            stands.state = state.to_string();
            stands.doing.clear();
        }
        self.say();
    }

    fn busy(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.state.starts_with("installing") || s.state.starts_with("removing"))
    }

    /// A file not installed: the password given was not the person's.
    pub fn refuse(&self) {
        self.set("failed The password is incorrect.");
    }

    pub fn ask(&self, rest: &str) {
        if self.busy() {
            return;
        }
        if !Path::new(PKG).exists() || !Path::new(SYSTEM).is_dir() {
            self.set("failed Apps can be installed once Saule Linux is installed.");
            return;
        }
        let (what, given) = rest.split_once(' ').unwrap_or((rest, ""));
        let given = given.trim().to_string();
        match what {
            "install" if is_name(&given) => {
                self.set(&format!("installing deb:{given}"));
                let this = self.clone();
                std::thread::spawn(move || this.install_package(&given));
            }
            "file" => match file_kind(&given) {
                Some(Kind::Deb) => {
                    self.set(&format!("installing file:{given}"));
                    let this = self.clone();
                    std::thread::spawn(move || this.install_package(&given));
                }
                Some(Kind::AppImage) => {
                    self.set(&format!("installing file:{given}"));
                    let this = self.clone();
                    std::thread::spawn(move || this.install_appimage(Path::new(&given)));
                }
                None => self.set("failed This file can't be installed."),
            },
            "remove" => {
                let known = self.0.lock().is_ok_and(|s| s.apps.iter().any(|a| a.id == given));
                if !known {
                    return;
                }
                self.set(&format!("removing {given}"));
                let this = self.clone();
                std::thread::spawn(move || this.remove(&given));
            }
            _ => {}
        }
    }

    /// An Ubuntu package (by name) or a downloaded one (by its file), and
    /// the apps its desktop entries are.
    fn install_package(&self, given: &str) {
        let before = entries();
        let result = self.follow(&["install", "-y", given]);
        if result.is_ok() {
            self.add_plugins();
        }
        let found = new_apps(&before, &entries());
        let package = if given.ends_with(".deb") {
            package_name(given)
        } else {
            Some(given.to_string())
        };
        match (result, package) {
            (Err(why), _) => self.set(&format!("failed The app couldn't be installed. {why}")),
            (Ok(()), None) => self.set("failed The app couldn't be installed."),
            (Ok(()), Some(package)) => {
                // A package with no entry of its own that was installed
                // already (asked for again): the entries it has.
                let found = if found.is_empty() { entries_of(&package) } else { found };
                if found.is_empty() {
                    self.set("failed This package has no app to open.");
                    return;
                }
                self.add(found.into_iter().map(|(entry, name)| App {
                    id: format!("deb:{package}"),
                    name,
                    entry,
                }));
            }
        }
    }

    /// What an app's toolkit needs to draw here and does not bring itself:
    /// Qt's Wayland platform plugin, a package of its own (without it a Qt
    /// app says "no Qt platform plugin could be initialized" and ends).
    fn add_plugins(&self) {
        let missing: Vec<&str> = TOOLKIT_PLUGINS
            .iter()
            .filter(|(library, plugins, _)| Path::new(library).exists() && !has_plugin(plugins))
            .map(|(_, _, package)| *package)
            .collect();
        if missing.is_empty() {
            return;
        }
        let mut words = vec!["install", "-y"];
        words.extend(&missing);
        let _ = self.follow(&words);
    }

    fn install_appimage(&self, file: &Path) {
        match unpack_appimage(file) {
            Ok(app) => self.add([app]),
            Err(why) => self.set(&format!("failed The app couldn't be installed. {why}")),
        }
    }

    fn add(&self, new: impl IntoIterator<Item = App>) {
        if let Ok(mut stands) = self.0.lock() {
            for app in new {
                stands.apps.retain(|a| a.entry != app.entry);
                stands.apps.push(app);
            }
            keep(&stands.apps);
            stands.state = "idle".into();
            stands.doing.clear();
        }
        self.say();
    }

    fn remove(&self, id: &str) {
        let result = if let Some(package) = id.strip_prefix("deb:") {
            self.follow(&["remove", "-y", package])
                .and_then(|()| self.follow(&["autoremove", "-y"]))
        } else if let Some(name) = id.strip_prefix("appimage:") {
            let _ = fs::remove_file(Path::new(ENTRIES).join(format!("{}.desktop", appimage_entry(name))));
            fs::remove_dir_all(Path::new(APPIMAGES).join(name)).map_err(|e| e.to_string())
        } else {
            Err(String::new())
        };
        if let Err(why) = result {
            self.set(&format!("failed The app couldn't be removed. {why}"));
            return;
        }
        if let Ok(mut stands) = self.0.lock() {
            stands.apps.retain(|a| a.id != id);
            keep(&stands.apps);
            stands.state = "idle".into();
        }
        self.say();
    }

    /// pkg run with `args`, each package it installs told (`(3/12) name
    /// version` is the third of twelve).
    fn follow(&self, args: &[&str]) -> Result<(), String> {
        // One pkg at a time: the plugins added at the start and an app
        // asked for meanwhile would write the same lists.
        static ONE: Mutex<()> = Mutex::new(());
        let _turn = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut child = Command::new(PKG)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut errors = String::new();
        let mut stderr = child.stderr.take();
        let errors_read = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(err) = stderr.as_mut() {
                let _ = err.read_to_string(&mut text);
            }
            text
        });
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some((step, count)) = step_of(&line) {
                    if let Ok(mut stands) = self.0.lock() {
                        stands.doing = format!("{step} {count}");
                    }
                    self.say();
                }
            }
        }
        if let Ok(text) = errors_read.join() {
            errors = text;
        }
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(errors.lines().last().unwrap_or("").trim_start_matches("pkg: ").to_string())
        }
    }
}

#[derive(Debug, PartialEq)]
enum Kind {
    Deb,
    AppImage,
}

/// What a file asked to be installed is: only a file of the person's
/// (in a home), a package or an AppImage by its name.
fn file_kind(path: &str) -> Option<Kind> {
    let p = Path::new(path);
    let at_home = path.starts_with("/data/home/") || path.starts_with("/home/");
    if !p.is_absolute() || !at_home || path.contains("/../") || !p.is_file() {
        return None;
    }
    let lower = path.to_lowercase();
    if lower.ends_with(".deb") {
        Some(Kind::Deb)
    } else if lower.ends_with(".appimage") {
        Some(Kind::AppImage)
    } else {
        None
    }
}

/// A package's name as Ubuntu spells them.
fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 100
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+-.".contains(c))
}

/// `(3/12) vlc 3.0.21`: 3 of 12.
fn step_of(line: &str) -> Option<(u32, u32)> {
    let inside = line.strip_prefix('(')?.split_once(')')?.0;
    let (step, count) = inside.split_once('/')?;
    Some((step.parse().ok()?, count.parse().ok()?))
}

/// The name of the package in a file, as pkg reads it.
fn package_name(file: &str) -> Option<String> {
    let out = Command::new(PKG).args(["name", file]).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Some(name).filter(|n| out.status.success() && is_name(n))
}

/// Each desktop entry there is: its id and what it says.
fn entries() -> BTreeSet<String> {
    fs::read_dir(ENTRIES)
        .map(|dir| {
            dir.filter_map(Result::ok)
                .filter_map(|e| e.file_name().to_str()?.strip_suffix(".desktop").map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The entries in `after` that were not in `before`, shown ones only,
/// with their names.
fn new_apps(before: &BTreeSet<String>, after: &BTreeSet<String>) -> Vec<(String, String)> {
    after
        .difference(before)
        .filter_map(|entry| {
            let text = fs::read_to_string(Path::new(ENTRIES).join(format!("{entry}.desktop"))).ok()?;
            Some((entry.clone(), shown_name(&text)?))
        })
        .collect()
}

/// The shown entries pkg says `package` put in place.
fn entries_of(package: &str) -> Vec<(String, String)> {
    let Ok(out) = Command::new(PKG).args(["files", package]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let entry = line.trim().split_once("/usr/share/applications/")?.1.strip_suffix(".desktop")?;
            let text = fs::read_to_string(Path::new(ENTRIES).join(format!("{entry}.desktop"))).ok()?;
            Some((entry.to_string(), shown_name(&text)?))
        })
        .collect()
}

/// A desktop entry's name, where it is an app to be shown: not one
/// hidden (`NoDisplay`), and not a setting or a service.
fn shown_name(text: &str) -> Option<String> {
    let mut name = None;
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        match line.split_once('=') {
            Some(("Name", value)) => name = Some(value.trim().to_string()),
            Some(("NoDisplay" | "Hidden", value)) if value.trim() == "true" => return None,
            Some(("Type", value)) if value.trim() != "Application" => return None,
            Some(("Terminal", value)) if value.trim() == "true" => return None,
            _ => {}
        }
    }
    name.filter(|n| !n.is_empty())
}

/// An AppImage unpacked into its own folder, its desktop entry pointed at
/// it: the image itself (a program that would unpack itself) never run
/// as root. Its filesystem starts where the ELF runtime before it ends.
fn unpack_appimage(file: &Path) -> Result<App, String> {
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
    let name = if name.is_empty() { "app".to_string() } else { name };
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
    let (entry_text, icon) = appimage_entry_text(&folder).ok_or("This AppImage has no app in it.")?;
    let shown = shown_name(&entry_text).unwrap_or_else(|| name.clone());
    let entry = appimage_entry(&name);
    let text = pointed(&entry_text, &folder, icon.as_deref());
    fs::create_dir_all(ENTRIES).map_err(|e| e.to_string())?;
    fs::write(Path::new(ENTRIES).join(format!("{entry}.desktop")), text).map_err(|e| e.to_string())?;
    Ok(App { id: format!("appimage:{name}"), name: shown, entry })
}

fn appimage_entry(name: &str) -> String {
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
    let entry = entry.canonicalize().ok().filter(|real| real.starts_with(&inside))?;
    let text = fs::read_to_string(&entry).ok()?;
    let icon_name = text.lines().find_map(|l| l.trim().strip_prefix("Icon=")).map(str::trim);
    let icon = icon_name
        .and_then(|n| ["png", "svg"].iter().map(|x| folder.join(format!("{n}.{x}"))).find(|p| p.is_file()))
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

fn kept(text: &str) -> Vec<App> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some(App {
                id: parts.next()?.to_string(),
                name: parts.next()?.to_string(),
                entry: parts.next()?.to_string(),
            })
        })
        .collect()
}

fn keep(apps: &[App]) {
    let text: String = apps.iter().map(|a| format!("{}\t{}\t{}\n", a.id, a.name, a.entry)).collect();
    if let Some(folder) = Path::new(KEPT).parent() {
        let _ = fs::create_dir_all(folder);
    }
    let _ = fs::write(KEPT, text);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_is_named_as_ubuntu_names_them() {
        assert!(is_name("vlc"));
        assert!(is_name("libreoffice-writer"));
        assert!(is_name("g++"));
        assert!(!is_name("vlc; rm -rf /"));
        assert!(!is_name("../x"));
        assert!(!is_name(""));
    }

    #[test]
    fn pkg_s_steps_are_read() {
        assert_eq!(step_of("(3/12) vlc 3.0.21"), Some((3, 12)));
        assert_eq!(step_of("To install: 12 packages"), None);
    }

    #[test]
    fn only_apps_to_show_are_named() {
        assert_eq!(shown_name("[Desktop Entry]\nType=Application\nName=VLC\n").as_deref(), Some("VLC"));
        assert_eq!(shown_name("[Desktop Entry]\nName=X\nNoDisplay=true\n"), None);
        assert_eq!(shown_name("[Desktop Entry]\nName=htop\nTerminal=true\n"), None);
        assert_eq!(
            shown_name("[Desktop Entry]\nName=A\n[Desktop Action new]\nName=New Window\n").as_deref(),
            Some("A")
        );
    }

    #[test]
    fn an_appimage_s_entry_runs_it_unpacked() {
        let text = "[Desktop Entry]\nName=Kdenlive\nExec=kdenlive %F\nTryExec=kdenlive\nIcon=kdenlive\n";
        let out = pointed(text, Path::new("/opt/k"), Some(Path::new("/opt/k/kdenlive.png")));
        assert_eq!(out, "[Desktop Entry]\nName=Kdenlive\nExec=/opt/k/AppRun %F\nIcon=/opt/k/kdenlive.png\n");
    }

    #[test]
    fn only_files_at_home_are_installed() {
        assert_eq!(file_kind("/etc/passwd"), None);
        assert_eq!(file_kind("relative.deb"), None);
        assert_eq!(file_kind("/data/home/a/../../../etc/x.deb"), None);
    }

    #[test]
    fn apps_are_kept_and_read_again() {
        let apps = kept("deb:vlc\tVLC media player\tvlc\nappimage:Kdenlive\tKdenlive\tsaule-appimage-Kdenlive\n");
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[1].entry, "saule-appimage-Kdenlive");
    }
}

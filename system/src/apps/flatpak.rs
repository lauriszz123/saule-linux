//! Apps from Flathub, installed with Flatpak into the data disk (DIR), for
//! every account, each one app (`flatpak:ID`) as the others are. Flatpak
//! itself is installed with the first such app: a machine that never
//! installs one never has it.
//!
//! An app's desktop entry and icons, which Flatpak keeps in its own
//! folder, are linked where the display server and the Wayland bridge
//! look for the others', and its entry starts it through `flatpak run`.
//!
//! Updated by themselves, with the apps from Ubuntu, once a day
//! (`update_all`).

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use std::sync::Mutex;

use super::jobs::{flatpak_progress, Phase, Slot};
use super::{App, Apps, ENTRIES};
use crate::tools::background;

const FLATPAK: &str = "/usr/bin/flatpak";
/// Where Flatpak keeps what it installs, and where it looks for it
/// (`/var/lib/flatpak`, which is in memory, links to it: init links the
/// data disk's /var/lib into it at every start).
pub const DIR: &str = "/data/system/var/lib/flatpak";
const LINKED: &str = "/var/lib/flatpak";
const REMOTE: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";
const ICONS: &str = "/usr/share/icons/hicolor";
/// What Flatpak needs beside itself: the portals an app opens files and
/// folders through, outside its sandbox.
const WITH: [&str; 3] = ["flatpak", "xdg-desktop-portal", "xdg-desktop-portal-gtk"];

/// NVIDIA's own driver, as Flatpak apps need it: an app draws with its
/// runtime's graphics libraries, and NVIDIA's are an add-on of their own
/// on Flathub for each version of the driver
/// (`org.freedesktop.Platform.GL.nvidia-580-196-11`), with a 32-bit one
/// for apps with 32-bit parts (Steam, Wine). Without it an app sees no
/// NVIDIA chip: an emulator listed none, and drew on the processor
/// (llvmpipe). Flatpak fetches it by itself only as it updates.
const NVIDIA_VERSION: &str = "/sys/module/nvidia/version";
const GL: &str = "org.freedesktop.Platform.GL";
const GL32: &str = "org.freedesktop.Platform.GL32";
/// The branch every NVIDIA add-on is on, whichever the runtime.
const GL_BRANCH: &str = "1.4";

/// The add-on's name for NVIDIA's driver `version` ("580.196.11"):
/// `nvidia-580-196-11`.
pub fn nvidia_extension(version: &str) -> Option<String> {
    let version = version.trim();
    let plain = !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.');
    plain.then(|| format!("nvidia-{}", version.replace('.', "-")))
}

/// What of NVIDIA's add-ons `dir` (Flatpak's own) wants for `extension`,
/// as references to install: none where no app is installed (no
/// runtime), the 32-bit one only where an app has 32-bit parts.
fn gl_wanted(dir: &Path, extension: &str) -> Vec<String> {
    let runtime = dir.join("runtime");
    if !runtime.join("org.freedesktop.Platform").is_dir() {
        return Vec::new();
    }
    let mut wanted = Vec::new();
    for (kind, needed) in [(GL, true), (GL32, runtime.join("org.freedesktop.Platform.Compat.i386").is_dir())] {
        let name = format!("{kind}.{extension}");
        if needed && !runtime.join(&name).is_dir() {
            wanted.push(format!("runtime/{name}/x86_64/{GL_BRANCH}"));
        }
    }
    wanted
}

/// NVIDIA's add-ons in `dir` for other versions of the driver than
/// `extension`: over 300 MB each, of no use once the driver is updated.
fn gl_stale(dir: &Path, extension: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir.join("runtime")) else {
        return Vec::new();
    };
    let mut stale: Vec<String> = entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            [GL, GL32].iter().any(|kind| {
                name.strip_prefix(&format!("{kind}."))
                    .is_some_and(|rest| rest.starts_with("nvidia-") && rest != extension)
            })
        })
        .collect();
    stale.sort();
    stale
}

fn flatpak() -> Command {
    let mut command = background(FLATPAK);
    command.env("FLATPAK_SYSTEM_DIR", DIR).stdin(Stdio::null());
    command
}

/// `/var/lib/flatpak` linked to DIR, as init links it at the next start.
fn link_dir() {
    let _ = fs::create_dir_all(DIR);
    if fs::symlink_metadata(LINKED).is_err() {
        let _ = fs::create_dir_all("/var/lib");
        let _ = symlink(DIR, LINKED);
    }
}

/// `app/org.gimp.GIMP/x86_64/stable`'s app id.
pub fn app_id(reference: &str) -> Option<&str> {
    let mut parts = reference.split('/');
    (parts.next() == Some("app"))
        .then(|| parts.next())
        .flatten()
        .filter(|id| crate::store::plain_id(id))
}

impl Apps {
    /// The Flathub app at `reference`, as `name`, as job `job`: a few
    /// download at once (`Slot`), the others waiting their turn.
    pub(super) fn install_flatpak(
        &self,
        job: &str,
        reference: &str,
        name: &str,
    ) -> Result<Vec<App>, String> {
        let id = app_id(reference)
            .ok_or("This app can't be installed.")?
            .to_string();
        {
            // Flatpak itself, and Flathub, once: the first app asked for
            // sets them up, the others asked meanwhile wait for it.
            static READY: Mutex<()> = Mutex::new(());
            let _once = READY.lock().unwrap_or_else(|e| e.into_inner());
            if !Path::new(FLATPAK).exists() {
                let mut words = vec!["install", "-y"];
                words.extend(WITH);
                self.follow(&words, None)
                    .map_err(|why| format!("Flatpak couldn't be installed. {why}"))?;
            }
            link_dir();
            let added = flatpak()
                .args([
                    "remote-add",
                    "--system",
                    "--if-not-exists",
                    "flathub",
                    REMOTE,
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !added.is_ok_and(|s| s.success()) {
                return Err("Unable to reach Flathub. Check the internet connection.".into());
            }
        }
        let _slot = Slot::take();
        self.progress(job, Phase::Downloading, 0);
        // Not `--noninteractive`: it would leave out the steps
        // (`Installing 2/6…`) that say how far it is.
        self.run_flatpak(
            &["install", "--system", "-y", "flathub", reference],
            Some(job),
        )
        .map_err(|why| format!("The app couldn't be installed. {why}"))?;
        let entry = export(&id).ok_or("This app has nothing to open.")?;
        // The first app brings the runtime: NVIDIA's add-on with it.
        let this = self.clone();
        std::thread::spawn(move || this.nvidia_for_flatpaks());
        Ok(vec![App {
            id: format!("flatpak:{id}"),
            name: name.to_string(),
            entry,
        }])
    }

    pub(super) fn remove_flatpak(&self, id: &str) -> Result<(), String> {
        self.run_flatpak(
            &["uninstall", "--system", "--noninteractive", "-y", id],
            None,
        )?;
        let _ = self.run_flatpak(
            &[
                "uninstall",
                "--system",
                "--noninteractive",
                "-y",
                "--unused",
            ],
            None,
        );
        unexport(id);
        Ok(())
    }

    /// Every app from Flathub updated, and what no app needs any more
    /// taken away.
    pub(super) fn update_flatpaks(&self) {
        if !Path::new(FLATPAK).exists() || !Path::new(DIR).is_dir() {
            return;
        }
        let _ = flatpak()
            .args(["update", "--system", "--noninteractive", "-y"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = flatpak()
            .args([
                "uninstall",
                "--system",
                "--noninteractive",
                "-y",
                "--unused",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        // An update may bring new icons or a changed entry.
        let ids: Vec<String> = self
            .0
            .lock()
            .map(|s| {
                s.apps
                    .iter()
                    .filter_map(|a| a.id.strip_prefix("flatpak:").map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            export(&id);
        }
    }

    /// NVIDIA's add-on for the driver running, where Flatpak apps are
    /// installed and it is not; those for other versions taken away.
    /// Whether nothing is left wanting.
    pub(super) fn nvidia_for_flatpaks(&self) -> bool {
        let Some(extension) = fs::read_to_string(NVIDIA_VERSION).ok().and_then(|v| nvidia_extension(&v)) else {
            return true;
        };
        if !Path::new(FLATPAK).exists() {
            return true;
        }
        let dir = Path::new(DIR);
        let mut done = true;
        for reference in gl_wanted(dir, &extension) {
            eprintln!("saule-system: apps: {reference} for NVIDIA's driver");
            if let Err(why) = self.run_flatpak(&["install", "--system", "--noninteractive", "-y", "flathub", &reference], None) {
                eprintln!("saule-system: apps: {reference} not installed: {why}");
                done = false;
            }
        }
        for old in gl_stale(dir, &extension) {
            let _ = self.run_flatpak(&["uninstall", "--system", "--noninteractive", "-y", &old], None);
        }
        done
    }

    /// flatpak run with `args`, as job `job`: how far it is told.
    fn run_flatpak(&self, args: &[&str], job: Option<&str>) -> Result<(), String> {
        let mut child = flatpak()
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let errors = child.stderr.take();
        let errors_read = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(err) = errors {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    text = line;
                }
            }
            text
        });
        if let Some(out) = child.stdout.take() {
            // Flatpak redraws a line with carriage returns as it goes.
            for line in BufReader::new(out).split(b'\r').map_while(Result::ok) {
                for part in String::from_utf8_lossy(&line).lines() {
                    if let (Some(id), Some((phase, percent))) = (job, flatpak_progress(part)) {
                        self.progress(id, phase, percent);
                    }
                }
            }
        }
        let last = errors_read.join().unwrap_or_default();
        let status = child.wait().map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(last
                .trim_start_matches("error: ")
                .trim_start_matches("Error: ")
                .to_string())
        }
    }
}

/// Flatpak's own folder of what it exports.
fn exports() -> PathBuf {
    Path::new(DIR).join("exports/share")
}

/// App `id`'s desktop entry and icons linked where the others' are: its
/// entry's name, if it has one.
fn export(id: &str) -> Option<String> {
    let entry = exports().join("applications").join(format!("{id}.desktop"));
    if !entry.is_file() {
        return None;
    }
    let _ = fs::create_dir_all(ENTRIES);
    let linked = Path::new(ENTRIES).join(format!("{id}.desktop"));
    let _ = fs::remove_file(&linked);
    symlink(&entry, &linked).ok()?;
    for icon in icons(id) {
        let Ok(within) = icon.strip_prefix(exports().join("icons/hicolor")) else {
            continue;
        };
        let at = Path::new(ICONS).join(within);
        if let Some(folder) = at.parent() {
            let _ = fs::create_dir_all(folder);
        }
        let _ = fs::remove_file(&at);
        let _ = symlink(&icon, &at);
    }
    Some(id.to_string())
}

fn unexport(id: &str) {
    let _ = fs::remove_file(Path::new(ENTRIES).join(format!("{id}.desktop")));
    for icon in icons(id) {
        if let Ok(within) = icon.strip_prefix(exports().join("icons/hicolor")) {
            let _ = fs::remove_file(Path::new(ICONS).join(within));
        }
    }
}

/// App `id`'s exported icons: `hicolor/<size>/apps/<id>.png` and `.svg`.
fn icons(id: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let hicolor = exports().join("icons/hicolor");
    for size in fs::read_dir(&hicolor).into_iter().flatten().flatten() {
        for ending in ["png", "svg"] {
            let icon = size.path().join("apps").join(format!("{id}.{ending}"));
            if icon.is_file() {
                found.push(icon);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_s_add_on_is_wanted_for_the_driver_running_and_old_ones_are_not() {
        assert_eq!(nvidia_extension("580.196.11\n").as_deref(), Some("nvidia-580-196-11"));
        assert_eq!(nvidia_extension(""), None);
        assert_eq!(nvidia_extension("../x"), None);

        let dir = std::env::temp_dir().join(format!("saule-flatpak-gl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // No app installed: nothing wanted.
        assert!(gl_wanted(&dir, "nvidia-580-196-11").is_empty());
        fs::create_dir_all(dir.join("runtime/org.freedesktop.Platform")).unwrap();
        assert_eq!(gl_wanted(&dir, "nvidia-580-196-11"), ["runtime/org.freedesktop.Platform.GL.nvidia-580-196-11/x86_64/1.4"]);
        // An app with 32-bit parts: the 32-bit one too.
        fs::create_dir_all(dir.join("runtime/org.freedesktop.Platform.Compat.i386")).unwrap();
        assert_eq!(gl_wanted(&dir, "nvidia-580-196-11").len(), 2);
        fs::create_dir_all(dir.join("runtime/org.freedesktop.Platform.GL.nvidia-580-196-11")).unwrap();
        fs::create_dir_all(dir.join("runtime/org.freedesktop.Platform.GL32.nvidia-580-196-11")).unwrap();
        assert!(gl_wanted(&dir, "nvidia-580-196-11").is_empty());
        // The driver updated: the old ones go, the default stays.
        fs::create_dir_all(dir.join("runtime/org.freedesktop.Platform.GL.default")).unwrap();
        assert_eq!(
            gl_stale(&dir, "nvidia-590-1-2"),
            ["org.freedesktop.Platform.GL.nvidia-580-196-11", "org.freedesktop.Platform.GL32.nvidia-580-196-11"]
        );
        assert!(gl_stale(&dir, "nvidia-580-196-11").is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reference_names_its_app() {
        assert_eq!(
            app_id("app/org.gimp.GIMP/x86_64/stable"),
            Some("org.gimp.GIMP")
        );
        assert_eq!(app_id("runtime/org.gnome.Platform/x86_64/51"), None);
        assert_eq!(app_id("app/../x86_64/stable"), None);
    }
}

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
    fn a_reference_names_its_app() {
        assert_eq!(
            app_id("app/org.gimp.GIMP/x86_64/stable"),
            Some("org.gimp.GIMP")
        );
        assert_eq!(app_id("runtime/org.gnome.Platform/x86_64/51"), None);
        assert_eq!(app_id("app/../x86_64/stable"), None);
    }
}

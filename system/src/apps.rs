//! The apps installed from the App Store or from a file (a downloaded
//! `.deb` or AppImage), as root: installed, kept track of, and removed.
//! Each is one app, whatever it came as, listed by the display server on
//! the home screen and in Spotlight, and opened by the Wayland bridge
//! from its desktop entry.
//!
//! How it stands, in `apps`:
//!
//!   state idle | failed WHY    WHY: the last job that failed
//!   job\tID\tPHASE\tPERCENT     each app being installed or removed
//!                              (apps/jobs.rs)
//!   app\tID\tNAME\tENTRY       each app: `deb:PACKAGE` or
//!                              `appimage:NAME`, its name, and its desktop
//!                              entry (the file's name without `.desktop`)
//!   still\tID                  one of them nothing updates: it came from a
//!                              file, and no archive has it (Discord's
//!                              `.deb`, an AppImage)
//!
//! The requests, as many at once as are asked (one each for an app):
//!
//!   apps install PACKAGE       an Ubuntu package, with what it needs; the
//!                              update of one that is installed
//!   apps get ID                the App Store's app ID, as the catalog
//!                              says this machine installs it: Ubuntu's
//!                              package or Flathub's (`flatpak:ID`,
//!                              apps/flatpak.rs)
//!   apps file PASSWORD\tPATH   a downloaded `.deb` or `.AppImage`, the
//!                              person's password first (main.rs)
//!   apps remove ID             an app installed here, with what nothing
//!                              else needs
//!   apps look                  say them again: something was installed or
//!                              taken away in the Terminal
//!
//! Kept, a line an app (ID, name, entry, between tabs), in KEPT.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use crate::files;

mod appimage;
mod flatpak;
mod jobs;
mod updates;

use appimage::{appimage_entry, unpack_appimage, APPIMAGES};
pub use jobs::Phase;
/// Where Flatpak keeps what it installs (`flatpak.rs`).
pub const FLATPAK_DIR: &str = flatpak::DIR;

const PKG: &str = "/bin/pkg";
const SYSTEM: &str = "/data/system";
const KEPT: &str = "/data/system/var/lib/saule/apps";
/// Where the desktop entries of what is installed are: /usr as it is
/// seen, whichever folder under it a package's files went to (the data
/// disk's /data/system/usr, or a stick's own, started from it).
const ENTRIES: &str = "/usr/share/applications";
/// And where any app's may be, Flathub's too.
const ENTRY_FOLDERS: [&str; 2] = [ENTRIES, "/var/lib/flatpak/exports/share/applications"];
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


#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub entry: String,
}

#[derive(Default)]
struct Stands {
    state: String,
    jobs: Vec<jobs::Job>,
    apps: Vec<App>,
    /// The packages among them that no archive has (`pkg still`).
    still: Vec<String>,
}

impl Stands {
    /// What is said of it all, a line each, with the entries in `folders`.
    fn said(&self, folders: &[&Path]) -> Vec<String> {
        let mut lines = vec![format!("state {}", self.state)];
        for job in &self.jobs {
            lines.push(format!("job\t{}\t{}\t{}", job.id, job.phase.word(), job.percent));
        }
        // One whose package was taken away in the Terminal opens nothing:
        // not said, though kept, for a start with the disk not there.
        for app in &self.apps {
            let text = entry_text(&app.entry, folders);
            if text.is_some() || self.jobs.iter().any(|job| job.id == app.id) {
                let name = text.and_then(|text| shown_name(&text)).unwrap_or_else(|| app.name.clone());
                lines.push(format!("app\t{}\t{name}\t{}", app.id, app.entry));
                if stays(&app.id, &self.still) {
                    lines.push(format!("still\t{}", app.id));
                }
            }
        }
        lines
    }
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
    updates::start(&apps);
    // Apps installed before their toolkit's Wayland plugin was added with
    // them (FCEUX, a Qt app, never opened): given it now, in the
    // background, as the network allows.
    let later = apps.clone();
    std::thread::spawn(move || {
        if later.0.lock().is_ok_and(|s| !s.apps.is_empty()) {
            later.add_plugins();
            // Reads pkg's lists, seconds of work on a netbook: once the
            // computer has started.
            std::thread::sleep(std::time::Duration::from_secs(90));
            later.find_still();
        }
    });
    // NVIDIA's driver running: its add-on for the Flatpak apps, once the
    // network is up, tried again until it comes (`flatpak.rs`).
    let nvidia = apps.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(30));
        while !nvidia.nvidia_for_flatpaks() {
            std::thread::sleep(std::time::Duration::from_secs(10 * 60));
        }
    });
    apps
}

impl Apps {
    fn say(&self) {
        let Ok(stands) = self.0.lock() else {
            return;
        };
        let lines = stands.said(&ENTRY_FOLDERS.map(Path::new));
        drop(stands);
        files::say("apps", &lines);
    }

    fn set(&self, state: &str) {
        if let Ok(mut stands) = self.0.lock() {
            stands.state = state.to_string();
        }
        self.say();
    }

    /// Which of the apps nothing updates, asked of pkg and said.
    fn find_still(&self) {
        let packages: Vec<String> = self
            .0
            .lock()
            .map(|s| s.apps.iter().filter_map(|a| a.id.strip_prefix("deb:")).map(str::to_string).collect())
            .unwrap_or_default();
        if packages.is_empty() {
            return;
        }
        let Ok(out) = crate::tools::background(PKG).arg("still").args(&packages).output() else {
            return;
        };
        if !out.status.success() {
            return;
        }
        let found = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
        if let Ok(mut stands) = self.0.lock() {
            stands.still = found;
        }
        self.say();
    }

    /// Something is being installed or removed.
    fn busy(&self) -> bool {
        self.0.lock().is_ok_and(|s| !s.jobs.is_empty())
    }

    /// A file not installed: the password given was not the person's.
    pub fn refuse(&self) {
        self.set("failed The password is incorrect.");
    }

    pub fn ask(&self, rest: &str) {
        if !Path::new(PKG).exists() || !Path::new(SYSTEM).is_dir() {
            self.set("failed Apps can be installed once Saule Linux is installed.");
            return;
        }
        let (what, given) = rest.split_once(' ').unwrap_or((rest, ""));
        let given = given.trim().to_string();
        if what == "look" {
            self.say();
            return;
        }
        let waiting = Phase::Waiting;
        match what {
            "get" => match crate::store::find(&given) {
                Some(app) if app.prefer == "flatpak" => {
                    self.run(format!("flatpak:{}", app.id), waiting, move |apps, job| {
                        apps.install_flatpak(job, &app.flatpak, &app.name)
                            .map_err(|why| couldnt(&app.name, "installed", &why))
                    });
                }
                Some(app) if is_name(&app.deb) => {
                    let package = app.deb.clone();
                    self.run(format!("deb:{package}"), waiting, move |apps, job| {
                        apps.install_package(job, &package)
                            .map_err(|why| couldnt(&app.name, "installed", &why))
                    });
                }
                _ => self.set("failed This app is not in the App Store."),
            },
            "install" if is_name(&given) => {
                self.run(format!("deb:{given}"), waiting, move |apps, job| {
                    apps.install_package(job, &given)
                        .map_err(|why| couldnt(&given, "installed", &why))
                });
            }
            "file" => match file_kind(&given) {
                Some(Kind::Deb) => {
                    self.run(format!("file:{given}"), waiting, move |apps, job| apps.install_package(job, &given));
                }
                Some(Kind::AppImage) => {
                    self.run(format!("file:{given}"), Phase::Installing, move |_, _| {
                        unpack_appimage(Path::new(&given)).map(|app| vec![app])
                    });
                }
                None => self.set("failed This file can't be installed."),
            },
            "remove" => {
                let name = self.0.lock().ok().and_then(|s| {
                    s.apps.iter().find(|a| a.id == given).map(|a| a.name.clone())
                });
                if let Some(name) = name {
                    self.run(given.clone(), Phase::Removing, move |apps, _| {
                        apps.remove(&given)
                            .map(|()| Vec::new())
                            .map_err(|why| couldnt(&name, "removed", &why))
                    });
                }
            }
            _ => {}
        }
    }

    /// An Ubuntu package (by name) or a downloaded one (by its file), and
    /// the apps its desktop entries are.
    fn install_package(&self, job: &str, given: &str) -> Result<Vec<App>, String> {
        let before = entries();
        // One that is there already, with a newer version: its update.
        let update = crate::packages::outdated(given);
        let result = self.follow(&[if update { "upgrade" } else { "install" }, "-y", given], Some(job));
        if update && result.is_ok() {
            let package = given.to_string();
            updates::note(&[format!("deb:{package}")]);
            std::thread::spawn(move || crate::packages::relist(Some(&package)));
        }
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
            (Err(why), _) => Err(format!("The app couldn't be installed. {why}")),
            (Ok(()), None) => Err("The app couldn't be installed.".into()),
            (Ok(()), Some(package)) => {
                // A package with no entry of its own that was installed
                // already (asked for again): the entries it has.
                let found = if found.is_empty() { entries_of(&package) } else { found };
                if found.is_empty() {
                    return Err("This package has no app to open.".into());
                }
                Ok(found
                    .into_iter()
                    .map(|(entry, name)| App { id: format!("deb:{package}"), name, entry })
                    .collect())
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
        let _ = self.follow(&words, None);
    }

    /// The app `id` taken away, with what nothing else needs.
    fn remove(&self, id: &str) -> Result<(), String> {
        let result = if let Some(package) = id.strip_prefix("deb:") {
            self.follow(&["remove", "-y", package], None)
                .and_then(|()| self.follow(&["autoremove", "-y"], None))
        } else if let Some(app) = id.strip_prefix("flatpak:") {
            self.remove_flatpak(app)
        } else if let Some(name) = id.strip_prefix("appimage:") {
            let _ = fs::remove_file(Path::new(ENTRIES).join(format!("{}.desktop", appimage_entry(name))));
            fs::remove_dir_all(Path::new(APPIMAGES).join(name)).map_err(|e| e.to_string())
        } else {
            Err(String::new())
        };
        result.map_err(|why| format!("The app couldn't be removed. {why}"))?;
        if let Ok(mut stands) = self.0.lock() {
            for app in stands.apps.iter().filter(|a| a.id == id) {
                crate::permissions::removed(&app.entry);
            }
            stands.apps.retain(|a| a.id != id);
            keep(&stands.apps);
        }
        Ok(())
    }
}

/// Whether app `id` stays as it is: an AppImage, or one of the packages
/// `still`. Flathub's are updated.
fn stays(id: &str, still: &[String]) -> bool {
    id.starts_with("appimage:") || id.strip_prefix("deb:").is_some_and(|package| still.iter().any(|s| s == package))
}

/// What went wrong with app `name`, as said: "“GIMP” couldn't be
/// installed. WHY". With several apps installed at once the name says
/// which; `why`'s own "The app couldn't be …" is not said twice.
fn couldnt(name: &str, done: &str, why: &str) -> String {
    let plain = format!("The app couldn't be {done}.");
    let rest = why.strip_prefix(plain.as_str()).unwrap_or(why).trim();
    if rest.is_empty() {
        format!("“{name}” couldn't be {done}.")
    } else {
        format!("“{name}” couldn't be {done}. {rest}")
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

/// The name of the package in a file, as pkg reads it.
fn package_name(file: &str) -> Option<String> {
    let out = Command::new(PKG).args(["name", file]).output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Some(name).filter(|n| out.status.success() && is_name(n))
}

/// Each desktop entry there is whose program is there.
fn entries() -> BTreeSet<String> {
    entries_in(Path::new(ENTRIES), &PROGRAMS.map(Path::new))
}

fn entries_in(folder: &Path, programs: &[&Path]) -> BTreeSet<String> {
    let Ok(dir) = fs::read_dir(folder) else {
        return BTreeSet::new();
    };
    dir.filter_map(Result::ok)
        .filter(|e| fs::read_to_string(e.path()).map_or(true, |text| runs(&text, programs)))
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".desktop").map(str::to_string))
        .collect()
}

/// Where a program an entry names may be.
const PROGRAMS: [&str; 3] = ["/usr/bin", "/usr/games", "/usr/local/bin"];

/// Whether the program an entry cannot do without (`TryExec`) is there.
/// Wine's entry comes with the system, as Ubuntu's package has none: it is
/// an app from when Wine is installed until it is removed.
fn runs(text: &str, programs: &[&Path]) -> bool {
    match text.lines().find_map(|line| line.trim().strip_prefix("TryExec=")).map(str::trim) {
        None | Some("") => true,
        // A whole path stays one when joined.
        Some(program) => programs.iter().any(|folder| folder.join(program).exists()),
    }
}

/// The desktop entry `entry`, from the first of `folders` that has it
/// (Flatpak's are links, to where its app is now). Its name is the one its
/// windows and its icon go by: the store's may be another ("Heroic", which
/// is Heroic Games Launcher), and was an app of its own on the home screen.
fn entry_text(entry: &str, folders: &[&Path]) -> Option<String> {
    folders
        .iter()
        .find_map(|folder| fs::read_to_string(folder.join(format!("{entry}.desktop"))).ok())
        .filter(|text| runs(text, &PROGRAMS.map(Path::new)))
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
    // The system's own entry for it (Wine's).
    if entries().contains(package) {
        if let Some(name) = entry_text(package, &[Path::new(ENTRIES)]).as_deref().and_then(shown_name) {
            return vec![(package.to_string(), name)];
        }
    }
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
    fn a_failure_names_its_app() {
        assert_eq!(
            couldnt("GIMP", "installed", "The app couldn't be installed. Unable to reach Flathub."),
            "“GIMP” couldn't be installed. Unable to reach Flathub."
        );
        assert_eq!(
            couldnt("GIMP", "installed", "The app couldn't be installed."),
            "“GIMP” couldn't be installed."
        );
        assert_eq!(
            couldnt("VLC", "installed", "This package has no app to open."),
            "“VLC” couldn't be installed. This package has no app to open."
        );
        assert_eq!(couldnt("VLC", "removed", ""), "“VLC” couldn't be removed.");
    }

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
    fn only_files_at_home_are_installed() {
        assert_eq!(file_kind("/etc/passwd"), None);
        assert_eq!(file_kind("relative.deb"), None);
        assert_eq!(file_kind("/data/home/a/../../../etc/x.deb"), None);
    }

    #[test]
    fn an_app_goes_by_its_entry_and_with_it() {
        let folder = std::env::temp_dir().join(format!("saule-entries-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let entry = "[Desktop Entry]\nType=Application\nName=GNU Image Manipulation Program\nExec=gimp\n";
        fs::write(folder.join("gimp.desktop"), entry).unwrap();
        std::os::unix::fs::symlink(folder.join("gone/app.desktop"), folder.join("org.a.B.desktop")).unwrap();
        let folders = [Path::new("/nowhere"), folder.as_path()];
        let gimp = entry_text("gimp", &folders).unwrap();
        assert_eq!(shown_name(&gimp).as_deref(), Some("GNU Image Manipulation Program"));
        assert!(entry_text("dolphin-emu", &folders).is_none());
        // A Flatpak's entry, its app gone from under it.
        assert!(entry_text("org.a.B", &folders).is_none());
        // Said by the entry's name, as its window and its menu say it, not
        // the store's; and not at all without its entry.
        let stands = Stands {
            state: "idle".into(),
            apps: kept("deb:gimp\tGIMP\tgimp\ndeb:dolphin-emu\tDolphin\tdolphin-emu\n"),
            ..Stands::default()
        };
        assert_eq!(stands.said(&folders), ["state idle", "app\tdeb:gimp\tGNU Image Manipulation Program\tgimp"]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn wine_is_an_app_once_it_is_installed() {
        let folder = std::env::temp_dir().join(format!("saule-wine-{}", std::process::id()));
        fs::create_dir_all(folder.join("bin")).unwrap();
        let text = include_str!("../../rootfs/usr/share/applications/wine.desktop");
        fs::write(folder.join("wine.desktop"), text).unwrap();
        let bin = folder.join("bin");
        let before = entries_in(&folder, &[&bin]);
        assert!(before.is_empty());
        fs::write(bin.join("wine"), "").unwrap();
        let after = entries_in(&folder, &[&bin]);
        assert!(after.contains("wine"));
        assert_eq!(shown_name(text).as_deref(), Some("Wine"));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_app_from_a_file_alone_stays_as_it_is() {
        let still = ["discord".to_string()];
        assert!(stays("deb:discord", &still) && stays("appimage:Obsidian", &still));
        assert!(!stays("deb:code", &still) && !stays("flatpak:discord", &still));
    }

    #[test]
    fn apps_are_kept_and_read_again() {
        let apps = kept("deb:vlc\tVLC media player\tvlc\nappimage:Kdenlive\tKdenlive\tsaule-appimage-Kdenlive\n");
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[1].entry, "saule-appimage-Kdenlive");
    }
}

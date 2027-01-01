//! The apps installed from the App Store kept up to date by themselves,
//! as an iPad's are: once a day, behind everything else, the Flathub apps
//! with Flatpak and the Ubuntu ones with pkg. What was updated is listed
//! in UPDATED (`ID UNIX-SECONDS` a line, newest first), for the App
//! Store's Updates.
//!
//! Not while an app is being installed or removed, nor on battery: a
//! laptop's updates wait for its charger.

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{Apps, PKG};
use crate::tools::background;

const UPDATED: &str = "/data/system/var/cache/store/updated";
const FIRST: Duration = Duration::from_secs(10 * 60);
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const WAIT: Duration = Duration::from_secs(30 * 60);
/// How many updates the list keeps.
const KEPT: usize = 100;

pub fn start(apps: &Apps) {
    let apps = apps.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FIRST);
        loop {
            if apps.busy() || on_battery() {
                std::thread::sleep(WAIT);
                continue;
            }
            apps.update_all();
            std::thread::sleep(EVERY);
        }
    });
}

/// Running on battery: a power supply that says it is not plugged in,
/// and none that says it is.
fn on_battery() -> bool {
    let mut mains = false;
    let mut online = false;
    for supply in fs::read_dir("/sys/class/power_supply")
        .into_iter()
        .flatten()
        .flatten()
    {
        let read = |f: &str| fs::read_to_string(supply.path().join(f)).unwrap_or_default();
        if read("type").trim() == "Mains" {
            mains = true;
            online |= read("online").trim() == "1";
        }
    }
    mains && !online
}

impl Apps {
    fn update_all(&self) {
        let ids: Vec<String> = self
            .0
            .lock()
            .map(|s| s.apps.iter().map(|a| a.id.clone()).collect())
            .unwrap_or_default();
        let before = versions(&ids);
        self.update_flatpaks();
        let packages: Vec<&str> = ids
            .iter()
            .filter_map(|id| id.strip_prefix("deb:"))
            .collect();
        if !packages.is_empty() && Path::new(PKG).exists() {
            let _ = background(PKG)
                .arg("upgrade")
                .arg("-y")
                .args(&packages)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let after = versions(&ids);
        let changed: Vec<String> = ids
            .iter()
            .zip(before.iter().zip(&after))
            .filter(|(_, (b, a))| !a.is_empty() && b != a)
            .map(|(id, _)| id.clone())
            .collect();
        if !changed.is_empty() {
            crate::packages::relist(None);
            note(&changed);
        }
    }
}

/// Put the apps `ids`, just updated, in the list of those that were: by
/// themselves, or asked for in the App Store.
pub fn note(ids: &[String]) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let old = fs::read_to_string(UPDATED).unwrap_or_default();
    if let Some(folder) = Path::new(UPDATED).parent() {
        let _ = fs::create_dir_all(folder);
    }
    let _ = fs::write(UPDATED, noted(ids, now, &old));
}

fn noted(ids: &[String], now: u64, old: &str) -> String {
    let mut lines: Vec<String> = ids.iter().map(|id| format!("{id} {now}")).collect();
    lines.extend(old.lines().map(str::to_string));
    lines.truncate(KEPT);
    lines.join("\n") + "\n"
}

/// Each app's version as installed now: its package's, or its Flatpak
/// commit; "" where it can't be told.
fn versions(ids: &[String]) -> Vec<String> {
    ids.iter()
        .map(|id| {
            if let Some(package) = id.strip_prefix("deb:") {
                package_version(package)
            } else if let Some(app) = id.strip_prefix("flatpak:") {
                fs::read_link(
                    Path::new(super::flatpak::DIR)
                        .join("app")
                        .join(app)
                        .join("current/active"),
                )
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default()
            } else {
                String::new()
            }
        })
        .collect()
}

/// pkg's record of `package`'s version: its line in pkg's `installed`
/// (NAME, VERSION, … between tabs).
fn package_version(package: &str) -> String {
    version_in(
        &fs::read_to_string("/data/system/var/lib/pkg/installed").unwrap_or_default(),
        package,
    )
}

fn version_in(installed: &str, package: &str) -> String {
    installed
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .find(|f| f.first() == Some(&package))
        .and_then(|f| f.get(1).map(|v| v.to_string()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_just_updated_is_listed_first() {
        let old = "flatpak:org.x.Y 50\n";
        assert_eq!(noted(&["deb:galculator".into()], 90, old), "deb:galculator 90\nflatpak:org.x.Y 50\n");
        let long: String = (0..KEPT).map(|i| format!("deb:a{i} 1\n")).collect();
        assert_eq!(noted(&["deb:b".into()], 2, &long).lines().count(), KEPT);
    }

    #[test]
    fn a_packages_version_is_read_from_pkgs_list() {
        let installed = "gimp\t3.2.1-1\tasked\ngimp-data\t3.2.1-1\tneeded\n";
        assert_eq!(version_in(installed, "gimp"), "3.2.1-1");
        assert_eq!(version_in(installed, "gim"), "");
    }
}

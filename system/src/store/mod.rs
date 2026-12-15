//! The App Store's catalog: every app on Flathub and every desktop app in
//! Ubuntu's archive, an app once (`catalog.rs`), made again once a day
//! (once a week on a small machine), and when asked (`store refresh`).
//! Read by the App Store from FOLDER; how it stands, in `store`:
//!
//!   state idle | refreshing | unavailable | failed WHY
//!   updated 1796834552       when it was last made, in Unix seconds
//!   apps 5532                how many apps it has
//!
//! Only on an installed system: apps are installed on its data disk.
//!
//! All of it runs behind everything else (`tools::background`): it is
//! work nobody waits on.

mod catalog;
mod entry;
mod flathub;
mod ubuntu;
mod xml;

pub use catalog::plain_id;

use std::collections::HashMap;
use std::fs;
use std::io::{BufReader, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::files;
use crate::tools::background;

pub const FOLDER: &str = "/data/system/var/cache/store";
const SYSTEM: &str = "/data/system";
const PKG: &str = "/bin/pkg";
const BUSYBOX: &str = "/usr/bin/busybox";
const ARCHIVE: &str = "https://archive.ubuntu.com/ubuntu";
const RELEASE: &str = "resolute";

const FIRST_LOOK: Duration = Duration::from_secs(3 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(60 * 60);
const FRESH: Duration = Duration::from_secs(24 * 60 * 60);
const FRESH_SMALL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How many of each of Flathub's lists the front page shows.
const LISTED: usize = 60;

#[derive(Clone)]
pub struct Store(Arc<Mutex<String>>);

pub fn start() -> Store {
    let store = Store(Arc::new(Mutex::new("idle".into())));
    if !Path::new(SYSTEM).is_dir() {
        store.set("unavailable");
        return store;
    }
    store.say();
    let later = store.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_LOOK);
        loop {
            if later.stale() {
                later.refresh();
            }
            std::thread::sleep(LOOK_EVERY);
        }
    });
    store
}

/// A machine that installs Ubuntu's package of an app where there is one,
/// and looks at the catalog less often: under 4 GB of memory, or under
/// 32 GB free on its data disk.
pub fn small() -> bool {
    let memory = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            let line = text
                .lines()
                .find(|l| l.starts_with("MemTotal:"))?
                .to_string();
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .unwrap_or(0);
    memory < 4 * 1024 * 1024 || free_bytes(Path::new(SYSTEM)) < 32 << 30
}

fn free_bytes(path: &Path) -> u64 {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return 0;
    };
    // SAFETY: a NUL-terminated path and a zeroed struct statvfs fills.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(name.as_ptr(), &mut stat) != 0 {
            return 0;
        }
        stat.f_bavail as u64 * stat.f_frsize as u64
    }
}

impl Store {
    fn set(&self, state: &str) {
        if let Ok(mut s) = self.0.lock() {
            *s = state.to_string();
        }
        self.say();
    }

    fn say(&self) {
        let state = self.0.lock().map(|s| s.clone()).unwrap_or_default();
        let mut lines = vec![format!("state {state}")];
        let index = Path::new(FOLDER).join("apps");
        if let Ok(made) = fs::metadata(&index).and_then(|m| m.modified()) {
            let at = made.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            lines.push(format!("updated {at}"));
        }
        if let Ok(text) = fs::read_to_string(&index) {
            lines.push(format!("apps {}", text.lines().count().saturating_sub(1)));
        }
        files::say("store", &lines);
    }

    fn stale(&self) -> bool {
        let fresh = if small() { FRESH_SMALL } else { FRESH };
        fs::metadata(Path::new(FOLDER).join("apps"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|made| SystemTime::now().duration_since(made).ok())
            .is_none_or(|age| age > fresh)
    }

    pub fn ask(&self, rest: &str) {
        if rest.trim() == "refresh" && Path::new(SYSTEM).is_dir() {
            let this = self.clone();
            std::thread::spawn(move || this.refresh());
        }
    }

    /// The catalog made again. One at a time; a refresh asked for while
    /// one runs is that one.
    pub fn refresh(&self) {
        static ONE: Mutex<()> = Mutex::new(());
        let Ok(_turn) = ONE.try_lock() else { return };
        self.set("refreshing");
        match make(Path::new(FOLDER)) {
            Ok(count) => {
                eprintln!("saule-system: the App Store's catalog has {count} apps");
                self.set("idle");
            }
            Err(why) => {
                eprintln!("saule-system: the App Store's catalog was not made: {why}");
                self.set(&format!("failed {why}"));
            }
        }
    }
}

/// Fetch both catalogs into `folder` and make the App Store's files.
fn make(folder: &Path) -> Result<usize, String> {
    let downloads = folder.join("downloads");
    fs::create_dir_all(&downloads).map_err(|e| e.to_string())?;
    for open in [folder, &folder.join("icons")] {
        let _ = fs::create_dir_all(open);
        let _ = fs::set_permissions(open, fs::Permissions::from_mode(0o755));
    }
    let offline = || "Unable to reach the App Store. Check the internet connection.".to_string();

    let flathub_file = downloads.join("flathub.xml.gz");
    fetch(flathub::APPSTREAM, &flathub_file).map_err(|_| offline())?;
    let mut flathub = Vec::new();
    unpacked(&flathub_file, |read| {
        flathub::read(read, |e| flathub.push(e))
    })?;

    let mut ubuntu = Vec::new();
    for component in ubuntu::COMPONENTS {
        let list = downloads.join(format!("ubuntu-{component}.yml.gz"));
        fetch(&ubuntu::components_url(ARCHIVE, RELEASE, component), &list)
            .map_err(|_| offline())?;
        unpacked(&list, |read| ubuntu::read(read, |e| ubuntu.push(e)))?;
        let icons = downloads.join(format!("icons-{component}.tar.gz"));
        if fetch(&ubuntu::icons_url(ARCHIVE, RELEASE, component), &icons).is_ok() {
            let _ = background(BUSYBOX)
                .args(["tar", "-xzf"])
                .arg(&icons)
                .arg("-C")
                .arg(folder.join("icons"))
                .stdin(Stdio::null())
                .status();
        }
    }
    // An icon only in Ubuntu's icon file: the one unpacked, by its path.
    for app in &mut ubuntu {
        if let Some(name) = app.icon.strip_prefix("cached:") {
            let path = folder.join("icons").join(name);
            app.icon = if plain_name(name) && path.is_file() {
                format!("file:{}", path.display())
            } else {
                String::new()
            };
        }
    }

    // Flathub's lists: every app's installs last month, a page at a time,
    // and what is trending and new for the front page.
    let mut installs: HashMap<String, u64> = HashMap::new();
    let mut popular = Vec::new();
    for page in 1..=40 {
        let Ok(json) = get(&format!(
            "{}/collection/popular?page={page}&per_page=250",
            flathub::API
        )) else {
            break;
        };
        let found = flathub::collection(&json);
        if found.is_empty() {
            break;
        }
        for (id, count) in found {
            popular.push(id.clone());
            installs.insert(id, count);
        }
    }
    let first = |path: &str| -> Vec<String> {
        get(&format!("{}/{path}?page=1&per_page={LISTED}", flathub::API))
            .map(|json| {
                flathub::collection(&json)
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect()
            })
            .unwrap_or_default()
    };
    popular.truncate(LISTED);
    let lists = [
        ("trending", first("collection/trending")),
        ("new", first("collection/recently-added")),
        ("popular", popular),
    ];

    let all = catalog::merge(flathub, ubuntu);
    let count =
        catalog::write(folder, all, &installs, &lists, small()).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&downloads);
    Ok(count)
}

/// A file's name with nothing odd in it.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.starts_with('.')
}

fn fetch(url: &str, to: &Path) -> Result<(), String> {
    let status = background(PKG)
        .arg("download")
        .arg(url)
        .arg(to)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() && to.is_file() {
        Ok(())
    } else {
        Err(format!("{url} could not be downloaded"))
    }
}

fn get(url: &str) -> Result<String, String> {
    let output = background(PKG)
        .args(["get", url])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("{url} could not be read"))
    }
}

/// `file` unpacked (gzip) and handed to `read` as it comes.
fn unpacked(file: &Path, read: impl FnOnce(BufReader<Box<dyn Read>>)) -> Result<(), String> {
    let mut child = background(BUSYBOX)
        .arg("zcat")
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let out: Box<dyn Read> = Box::new(child.stdout.take().ok_or("no output")?);
    read(BufReader::with_capacity(1 << 16, out));
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}

/// The catalog's line for app `id`, if it has one: what saule-system
/// installs when the App Store asks for it by id.
pub fn find(id: &str) -> Option<Listing> {
    if !plain_id(id) {
        return None;
    }
    let text = fs::read_to_string(PathBuf::from(FOLDER).join("apps")).ok()?;
    text.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split('\t').collect();
        (fields.first() == Some(&id) && fields.len() >= 8).then(|| Listing {
            id: id.to_string(),
            name: fields[1].to_string(),
            flatpak: fields[5].to_string(),
            deb: fields[6].to_string(),
            prefer: fields[7].to_string(),
        })
    })
}

/// What the catalog says of an app, to install it.
#[derive(Debug, PartialEq)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub flatpak: String,
    pub deb: String,
    pub prefer: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real catalogs, read and merged as the machine does: run with
    /// `--ignored` after fetching them into SAULE_STORE_DATA.
    #[test]
    #[ignore]
    fn the_real_catalogs_merge() {
        let Some(data) = std::env::var_os("SAULE_STORE_DATA") else {
            return;
        };
        let data = PathBuf::from(data);
        let open = |name: &str| {
            let child = std::process::Command::new("zcat")
                .arg(data.join(name))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            BufReader::new(child.stdout.unwrap())
        };
        let mut flathub = Vec::new();
        flathub::read(open("flathub.xml.gz"), |e| flathub.push(e));
        let mut ubuntu = Vec::new();
        for c in ubuntu::COMPONENTS {
            ubuntu::read(open(&format!("ubuntu-{c}.yml.gz")), |e| ubuntu.push(e));
        }
        let (f, u) = (flathub.len(), ubuntu.len());
        let verified = flathub.iter().filter(|e| e.verified).count();
        let all = catalog::merge(flathub, ubuntu);
        let both = all
            .iter()
            .filter(|e| !e.flatpak.is_empty() && !e.deb.is_empty())
            .count();
        eprintln!(
            "flathub {f} (verified {verified}), ubuntu {u}, merged {} (on both {both})",
            all.len()
        );
        let gimp = all.iter().find(|e| e.id == "org.gimp.GIMP").unwrap();
        eprintln!("{gimp:#?}");
        assert!(f > 3000 && u > 1500 && both > 200);
        let folder = std::env::temp_dir().join("saule-store-real");
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let n = catalog::write(&folder, all, &HashMap::new(), &[], false).unwrap();
        eprintln!(
            "written {n}, index {} bytes",
            fs::metadata(folder.join("apps")).unwrap().len()
        );
    }
}

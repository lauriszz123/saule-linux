//! What is left to do once packages' files are in their places or taken
//! away: the links between them (`update-alternatives`), the settings
//! files Ubuntu's `ucf` copies into /etc, and the caches its install
//! scripts ("triggers") build from what packages put down. pkg runs no
//! install script (`main.rs`): each thing here is one that apps do not
//! start without, or do not find their pictures, fonts or files by.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::db::Db;
use crate::layout::Layout;
use crate::net;

/// The folders something was put in or taken from, for the caches made
/// from what is in them.
#[derive(Default)]
pub struct Touched {
    folders: HashSet<PathBuf>,
    pub libraries: bool,
    /// What was taken away, for `uncover`.
    pub gone: Vec<PathBuf>,
}

impl Touched {
    pub fn add<'a>(&mut self, files: impl IntoIterator<Item = &'a PathBuf>) {
        for file in files {
            if let Some(folder) = file.parent().filter(|folder| !self.folders.contains(*folder)) {
                self.folders.insert(folder.to_path_buf());
            }
            self.libraries |= file.file_name().is_some_and(|name| name.to_string_lossy().contains(".so"));
        }
    }

    pub fn under(&self, folder: &Path) -> bool {
        self.folders.iter().any(|touched| touched.starts_with(folder))
    }
}

/// The image's own files that packages had covered, seen again. The data
/// disk's `usr` lies over the image's, and a file taken away from there
/// leaves a mark in it (a "whiteout") that hides the image's as well: with
/// `less` removed there was not BusyBox's `less` either, and without
/// Ubuntu's `sh` or a library it had replaced there would be none at all.
/// `upper` is that `usr` on the disk, `usr` the whole.
fn uncover(upper: &Path, usr: &Path, gone: &[PathBuf]) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let mut any = false;
    for file in gone {
        let Some(mark) = file.strip_prefix(usr).ok().map(|inside| upper.join(inside)) else {
            continue;
        };
        if fs::symlink_metadata(&mark).is_ok_and(|m| m.file_type().is_char_device() && m.rdev() == 0) {
            any |= fs::remove_file(&mark).is_ok();
        }
    }
    any
}

/// The files of the image that an older pkg left hidden as it took a
/// package away, for `uncover_live`.
pub fn hidden(layout: &Layout) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if layout.live {
        hidden_in(&layout.etc.with_file_name("usr"), &layout.usr, &mut found);
    }
    found
}

fn hidden_in(upper: &Path, usr: &Path, found: &mut Vec<PathBuf>) {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    for entry in fs::read_dir(upper).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let at = usr.join(entry.file_name());
        if meta.is_dir() {
            hidden_in(&entry.path(), &at, found);
        } else if meta.file_type().is_char_device() && meta.rdev() == 0 {
            found.push(at);
        }
    }
}

/// `uncover` on the running system. The kernel remembers for a while that
/// there was no such file, until it is told to look again.
pub fn uncover_live(layout: &Layout, gone: &[PathBuf]) {
    if layout.live && uncover(&layout.etc.with_file_name("usr"), &layout.usr, gone) {
        let _ = fs::write("/proc/sys/vm/drop_caches", "2");
    }
}

/// The links /bin and /sbin have to commands in /usr (`link_command`, and
/// init's at the start) that lead nowhere now that `gone` is taken away.
pub fn unlink_commands(root: &Path, gone: &[PathBuf]) {
    for file in gone {
        for (from, into) in [("/usr/bin", "bin"), ("/usr/sbin", "sbin")] {
            let Some(name) = file.file_name().filter(|_| file.parent() == Some(Path::new(from))) else {
                continue;
            };
            let at = root.join(into).join(name);
            if fs::symlink_metadata(&at).is_ok_and(|link| link.is_symlink()) && !at.exists() {
                let _ = fs::remove_file(&at);
            }
        }
    }
}

/// How many packages have each file, so that one that moved from a package
/// to another, or is in two, is not taken away with the first of them.
/// Kept as numbers made from the paths: there are some hundred thousand.
pub struct Owners(HashMap<u64, u32>);

impl Owners {
    pub fn of(db: &Db) -> Owners {
        let mut owners = Owners(HashMap::new());
        for name in db.installed.keys() {
            owners.add(&db.files(name));
        }
        owners
    }

    fn number(file: &Path) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        file.hash(&mut hasher);
        hasher.finish()
    }

    pub fn add(&mut self, files: &[PathBuf]) {
        for file in files {
            *self.0.entry(Owners::number(file)).or_default() += 1;
        }
    }

    /// `file` is one package's less: whether it is nobody's now.
    pub fn less(&mut self, file: &Path) -> bool {
        match self.0.get_mut(&Owners::number(file)) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count == 0
            }
            None => true,
        }
    }
}

/// The folders `files` were in that are empty now, taken away, and those
/// over them: never `/usr/bin` and the like, which are the system's.
pub fn prune(layout: &Layout, files: &[PathBuf]) {
    let folders: HashSet<&Path> = files.iter().filter_map(|file| file.parent()).collect();
    for folder in folders {
        let mut at = Some(folder);
        while let Some(folder) = at.filter(|folder| own_folder(layout, folder)) {
            if fs::remove_dir(folder).is_err() {
                break;
            }
            at = folder.parent();
        }
    }
}

/// Whether a folder is a package's own: two under /usr (`/usr/share/gimp`)
/// or deeper, one under /opt. Two that others write in as well are not:
/// where apps' entries are, and the keys of makers' archives.
fn own_folder(layout: &Layout, folder: &Path) -> bool {
    if ["share/applications", "share/keyrings"].iter().any(|shared| folder == layout.usr.join(shared)) {
        return false;
    }
    let deep = |base: &Path| folder.strip_prefix(base).map_or(0, |rest| rest.components().count());
    deep(&layout.usr) >= 2 || deep(&layout.opt) >= 1
}

// ---- settings files ----------------------------------------------------

/// The files packages put in /etc, as they put them (a hash each): one that
/// is still so is replaced by a newer package's, one the person changed is
/// theirs and stays. A line each, `HASH PATH`.
pub struct Settings {
    file: PathBuf,
    was: HashMap<PathBuf, String>,
    changed: bool,
}

impl Settings {
    pub fn open(layout: &Layout) -> Settings {
        let file = layout.state().join("settings");
        let was = fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(hash, path)| (PathBuf::from(path), hash.to_string()))
            .collect();
        Settings { file, was, changed: false }
    }

    /// Whether a package's file may go to `at`: nothing is there, or what a
    /// package put there, not changed since.
    pub fn may_put(&self, at: &Path) -> bool {
        match fs::symlink_metadata(at) {
            Err(_) => true,
            Ok(meta) => {
                meta.is_file()
                    && self.was.get(at).is_some_and(|hash| net::sha256_file(at).is_ok_and(|now| now == *hash))
            }
        }
    }

    /// `at` is as a package put it.
    pub fn put(&mut self, at: &Path) {
        if let Ok(hash) = net::sha256_file(at) {
            self.was.insert(at.to_path_buf(), hash);
            self.changed = true;
        }
    }

    pub fn save(&self) -> io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let mut lines: Vec<String> = self.was.iter().map(|(path, hash)| format!("{hash} {}\n", path.display())).collect();
        lines.sort();
        let part = self.file.with_extension("part");
        fs::write(&part, lines.concat())?;
        fs::rename(part, &self.file)
    }
}

/// The files a package's script copies into /etc with `ucf`, copied:
/// LibreOffice's settings are a link to one, and it does not start
/// without it.
pub fn copy_settings(layout: &Layout, settings: &mut Settings, said: &[(String, String)]) -> Vec<PathBuf> {
    let mut made = Vec::new();
    for (from, to) in said {
        let (Some(from), Some(to)) = (layout.place(Path::new(from)), layout.place(Path::new(to))) else {
            continue;
        };
        if !to.starts_with(&layout.etc) || !from.is_file() || !settings.may_put(&to) {
            continue;
        }
        let folder = to.parent().map(fs::create_dir_all);
        if folder.is_some_and(|made| made.is_ok()) && fs::copy(&from, &to).is_ok() {
            settings.put(&to);
            made.push(to);
        }
    }
    made
}

// ---- icons -------------------------------------------------------------

/// The pictures of a package's own folder that its script has among the
/// icons (Chrome's), copied there, each in the folder of its size.
pub fn put_icons(layout: &Layout, icons: &[(String, String)]) -> Vec<PathBuf> {
    let mut made = Vec::new();
    let files = icons.iter().flat_map(|(file, name)| {
        let from = layout.place(Path::new(file)).map(|from| every(&from)).unwrap_or_default();
        from.into_iter().map(move |from| (from, name))
    });
    for (from, name) in files {
        let Some((w, h)) = png_size(&from) else {
            continue;
        };
        let folder = layout.usr.join(format!("share/icons/hicolor/{w}x{h}/apps"));
        let at = folder.join(format!("{name}.png"));
        if fs::create_dir_all(&folder).is_ok() && fs::copy(&from, &at).is_ok() {
            made.push(at);
        }
    }
    made
}

/// The files of a package's own that its script copies to where the
/// desktop looks: again with each version of it.
pub fn put_copies(layout: &Layout, copies: &[(String, String)]) -> Vec<PathBuf> {
    let place = |path: &str| layout.place(Path::new(path));
    let mut made = Vec::new();
    for (from, to) in copies {
        let (Some(from), Some(to)) = (place(from), place(to)) else {
            continue;
        };
        let folder = to.parent().is_some_and(|folder| fs::create_dir_all(folder).is_ok());
        if from.is_file() && folder && fs::copy(&from, &to).is_ok() {
            made.push(to);
        }
    }
    made
}

/// `file`, or every file a `*` in its name stands for.
fn every(file: &Path) -> Vec<PathBuf> {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let (Some((start, end)), Some(folder)) = (name.split_once('*'), file.parent()) else {
        return vec![file.to_path_buf()];
    };
    let names = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
    let mut found: Vec<PathBuf> = names
        .filter(|name| name.len() >= start.len() + end.len() && name.starts_with(start) && name.ends_with(end))
        .map(|name| folder.join(name))
        .collect();
    found.sort();
    found
}

/// How big the PNG picture `file` is.
fn png_size(file: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0; 24];
    fs::File::open(file).ok()?.read_exact(&mut head).ok()?;
    let side = |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    (head.starts_with(b"\x89PNG\r\n\x1a\n") && &head[12..16] == b"IHDR").then(|| (side(16), side(20)))
}

// ---- links -------------------------------------------------------------

/// Where the links each package's script makes are kept, a file a package,
/// `LINK<tab>PATH` a line; an empty one where it makes none, which says
/// that its script has been read (`mend.rs`).
fn links_folder(layout: &Layout) -> PathBuf {
    layout.state().join("links")
}

pub fn keep_links(layout: &Layout, name: &str, links: &[(String, String)]) -> io::Result<()> {
    let file = links_folder(layout).join(name);
    fs::create_dir_all(links_folder(layout))?;
    let lines: String = links.iter().map(|(link, path)| format!("{link}\t{path}\n")).collect();
    fs::write(file, lines)
}

pub fn has_links(layout: &Layout, name: &str) -> bool {
    links_folder(layout).join(name).exists()
}

pub fn forget_links(layout: &Layout, name: &str) {
    let _ = fs::remove_file(links_folder(layout).join(name));
}

/// The links packages' scripts make, made once every package is in its
/// place: a link whose program is there, where nothing else is. libwine
/// names Wine's programs, which come with another package after it. One
/// that points at what has been taken away gives its place to another
/// package's.
pub fn make_links(layout: &Layout, db: &Db) -> io::Result<Vec<PathBuf>> {
    let mut all = Vec::new();
    for name in db.installed.keys() {
        let Ok(text) = fs::read_to_string(links_folder(layout).join(name)) else {
            continue;
        };
        for (link, path) in text.lines().filter_map(|line| line.split_once('\t')) {
            if let (Some(at), Some(target)) = (layout.place(Path::new(link)), layout.place(Path::new(path))) {
                all.push((name.clone(), at, path.to_string(), target.exists()));
            }
        }
    }
    let ours: HashSet<(&Path, &str)> = all.iter().map(|(_, at, path, _)| (at.as_path(), path.as_str())).collect();
    let mut made = Vec::new();
    for (name, at, path, there) in &all {
        if !there {
            continue;
        }
        if let Ok(now) = fs::read_link(at) {
            let gone = layout.place(&now).is_none_or(|target| !target.exists());
            // BusyBox's stand-in (`awk`) gives way as it does to a file.
            let stand_in = now == Path::new("busybox");
            if stand_in || gone && now.to_str().is_some_and(|now| ours.contains(&(at.as_path(), now))) {
                let _ = fs::remove_file(at);
            }
        }
        // One there already as it should be is the package's still: a new
        // version of it counts its files afresh, and a link left out would
        // stay when the package goes.
        let has = fs::read_link(at).is_ok_and(|now| now == Path::new(path));
        if !has && fs::symlink_metadata(at).is_ok() {
            continue;
        }
        if let Some(folder) = at.parent().filter(|_| !has) {
            fs::create_dir_all(folder)?;
        }
        if has || symlink(path, at).is_ok() {
            if !has {
                made.push(at.clone());
            }
            let mut files = db.files(name);
            if !files.contains(at) {
                files.push(at.clone());
                db.set_files(name, &files)?;
            }
        }
    }
    Ok(made)
}

/// Wine's own copies of zlib, which Ubuntu's libwine makes as it is
/// installed, from the ones for Windows it depends on, with a mark that
/// says they are Wine's: without them `user32.dll` does not load, and no
/// Windows program opens a window. What was made.
pub fn wine_zlib(layout: &Layout) -> Vec<PathBuf> {
    const MARK: &[u8; 32] = b"Wine builtin DLL\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let mut made = Vec::new();
    for (theirs, wines) in [("i686", "i386"), ("x86_64", "x86_64")] {
        let from = layout.usr.join(format!("{theirs}-w64-mingw32/lib/zlib1.dll"));
        let folder = layout.usr.join(format!("lib/x86_64-linux-gnu/wine/{wines}-windows"));
        let to = folder.join("zlib1.dll");
        if !from.is_file() || !folder.is_dir() || newer(&to, &from) {
            continue;
        }
        let Ok(mut bytes) = fs::read(&from) else {
            continue;
        };
        if bytes.len() < 96 {
            continue;
        }
        bytes[64..96].copy_from_slice(MARK);
        if fs::write(&to, bytes).is_ok() {
            made.push(to);
        }
    }
    made
}

fn newer(file: &Path, than: &Path) -> bool {
    let at = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
    matches!((at(file), at(than)), (Some(file), Some(than)) if file >= than)
}

// ---- caches ------------------------------------------------------------

/// A cache one of Ubuntu's triggers builds.
struct Cache {
    tool: String,
    args: Vec<String>,
    /// What it is made from.
    from: String,
    /// The file it makes; none where that is not one of a fixed name.
    to: Option<String>,
}

/// What Ubuntu's install scripts build from what packages put down, which
/// pkg does not run: without the compiled settings schemas a GTK app stops
/// at once; without the others pictures, icons, fonts, file types, the apps
/// that open a file and ways to type are not found. Each only where its
/// tool is, where something it is made from was `touched` or it has not
/// been made, and quietly.
pub fn caches(touched: &Touched) {
    for cache in all_caches(touched) {
        let from = Path::new(&cache.from);
        if !Path::new(&cache.tool).exists() || !from.exists() {
            continue;
        }
        let made = cache.to.as_ref().is_none_or(|to| Path::new(to).exists());
        if made && !touched.under(from) {
            continue;
        }
        let _ = Command::new(&cache.tool)
            .args(&cache.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

fn all_caches(touched: &Touched) -> Vec<Cache> {
    let lib = "/usr/lib/x86_64-linux-gnu";
    // GLib's own tools are where its library package puts them for its
    // triggers, and in /usr/bin where libglib2.0-bin is installed too.
    let glib = |tool: &str| {
        let own = format!("{lib}/glib-2.0/{tool}");
        if Path::new(&own).exists() { own } else { format!("/usr/bin/{tool}") }
    };
    let cache = |tool: String, args: &[&str], from: &str, to: Option<String>| Cache {
        tool,
        args: args.iter().map(|arg| arg.to_string()).collect(),
        from: from.to_string(),
        to,
    };
    let schemas = "/usr/share/glib-2.0/schemas";
    let loaders = format!("{lib}/gdk-pixbuf-2.0/2.10.0");
    let vlc = format!("{lib}/vlc/plugins");
    let mut all = vec![
        cache(glib("glib-compile-schemas"), &[schemas], schemas, Some(format!("{schemas}/gschemas.compiled"))),
        cache(
            format!("{lib}/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders"),
            &["--update-cache"],
            &loaders,
            Some(format!("{loaders}/loaders.cache")),
        ),
        cache(
            "/usr/bin/update-mime-database".into(),
            &["/usr/share/mime"],
            "/usr/share/mime/packages",
            Some("/usr/share/mime/mime.cache".into()),
        ),
        // Which apps open a kind of file: what "Open With" lists.
        cache(
            "/usr/bin/update-desktop-database".into(),
            &["-q"],
            "/usr/share/applications",
            Some("/usr/share/applications/mimeinfo.cache".into()),
        ),
        cache("/usr/bin/fc-cache".into(), &[], "/usr/share/fonts", None),
        // VLC reads each of its hundreds of plugins at every start without.
        cache(format!("{lib}/vlc/vlc-cache-gen"), &[&vlc], &vlc, Some(format!("{vlc}/plugins.dat"))),
        cache("/usr/bin/dot".into(), &["-c"], &format!("{lib}/graphviz"), None),
    ];
    // GLib's modules, and GTK 4's, which are of the same kind.
    for folder in ["gio/modules", "gtk-4.0/4.0.0/immodules", "gtk-4.0/4.0.0/printbackends", "gtk-4.0/4.0.0/media"] {
        let folder = format!("{lib}/{folder}");
        all.push(cache(glib("gio-querymodules"), &[&folder], &folder, Some(format!("{folder}/giomodule.cache"))));
    }
    // Ways to type (Chinese, Japanese, …) in GTK 3 and 2.
    for (package, version, folder) in [("libgtk-3-0t64", "3.0", "gtk-3.0/3.0.0"), ("libgtk2.0-0t64", "2.0", "gtk-2.0/2.10.0")] {
        all.push(cache(
            format!("{lib}/{package}/gtk-query-immodules-{version}"),
            &["--update-cache"],
            &format!("{lib}/{folder}/immodules"),
            Some(format!("{lib}/{folder}/immodules.cache")),
        ));
    }
    for theme in icon_themes(Path::new("/usr/share/icons"), touched) {
        let folder = format!("/usr/share/icons/{theme}");
        all.push(cache(
            "/usr/bin/gtk-update-icon-cache".into(),
            &["-q", "-f", "-t", &folder],
            &folder,
            Some(format!("{folder}/icon-theme.cache")),
        ));
    }
    all
}

/// The icon themes whose cache is to be made: the two every GTK app looks
/// in, and any other that has something new in it.
fn icon_themes(icons: &Path, touched: &Touched) -> Vec<String> {
    let mut themes: Vec<String> = fs::read_dir(icons)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("index.theme").is_file())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| ["hicolor", "Adwaita"].contains(&name.as_str()) || touched.under(&icons.join(name)))
        .collect();
    themes.sort();
    themes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Installed;

    fn root(name: &str) -> (PathBuf, Layout) {
        let root = std::env::temp_dir().join(format!("pkg-after-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let layout = Layout::into(&root);
        fs::create_dir_all(layout.state()).unwrap();
        (root, layout)
    }

    fn file(at: &Path, text: &str) {
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(at, text).unwrap();
    }

    fn have(db: &mut Db, name: &str) {
        db.installed.insert(name.into(), Installed { version: "1".into(), asked: true });
    }

    #[test]
    fn an_app_s_own_pictures_are_its_icons() {
        let (root, layout) = root("own-icons");
        let folder = root.join("opt/google/chrome");
        fs::create_dir_all(&folder).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend([0, 0, 1, 0, 0, 0, 1, 0]);
        fs::write(folder.join("logo.png"), &png).unwrap();
        fs::write(folder.join("text.png"), "no picture").unwrap();
        let icon = |file: &str| (format!("/opt/google/chrome/{file}"), "google-chrome".to_string());
        let made = put_icons(&layout, &[icon("logo.png"), icon("text.png"), icon("gone.png")]);
        assert_eq!(made, [root.join("usr/share/icons/hicolor/256x256/apps/google-chrome.png")]);
        assert_eq!(fs::read(&made[0]).unwrap(), png);
        assert_eq!(put_icons(&layout, &[icon("lo*.png")]), made, "a loop's");
        let to = "/usr/share/mime/packages/x.xml".to_string();
        let copies = [("/opt/google/chrome/text.png".to_string(), to.clone()), ("/opt/gone".to_string(), to)];
        assert_eq!(put_copies(&layout, &copies), [root.join("usr/share/mime/packages/x.xml")]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_link_is_made_once_what_it_points_at_is_there() {
        let (root, layout) = root("links");
        let mut db = Db::open(&layout.state());
        have(&mut db, "libwine");
        let said = [("/usr/bin/wine".to_string(), "/usr/bin/wine-stable".to_string())];
        keep_links(&layout, "libwine", &said).unwrap();
        assert!(make_links(&layout, &db).unwrap().is_empty(), "nothing to point at");
        file(&root.join("usr/bin/wine-stable"), "");
        assert_eq!(make_links(&layout, &db).unwrap(), [root.join("usr/bin/wine")]);
        assert_eq!(fs::read_link(root.join("usr/bin/wine")).unwrap(), Path::new("/usr/bin/wine-stable"));
        assert_eq!(db.files("libwine"), [root.join("usr/bin/wine")], "taken away with its package");
        assert!(make_links(&layout, &db).unwrap().is_empty());
        // A new version of it, over the link of the last.
        db.set_files("libwine", &[]).unwrap();
        assert!(make_links(&layout, &db).unwrap().is_empty());
        assert_eq!(db.files("libwine"), [root.join("usr/bin/wine")], "still");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn busybox_s_stand_in_gives_way_to_a_package_s_program() {
        let (root, layout) = root("stand-in");
        let mut db = Db::open(&layout.state());
        have(&mut db, "mawk");
        file(&root.join("usr/bin/mawk"), "");
        symlink("busybox", root.join("usr/bin/awk")).unwrap();
        keep_links(&layout, "mawk", &[("/usr/bin/awk".into(), "/usr/bin/mawk".into())]).unwrap();
        make_links(&layout, &db).unwrap();
        assert_eq!(fs::read_link(root.join("usr/bin/awk")).unwrap(), Path::new("/usr/bin/mawk"));
        let _ = fs::remove_dir_all(root);
    }

    /// Over the image as on the running system: an overlay, which needs a
    /// namespace of its own (`unshare`), where the kernel allows one.
    #[test]
    fn a_package_taken_away_gives_back_the_image_s_own_file() {
        let (root, _) = root("overlay");
        for folder in ["image", "disk/usr", "work", "usr"] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        fs::write(root.join("image/less"), "BusyBox's").unwrap();
        fs::write(root.join("disk/usr/less"), "Ubuntu's").unwrap();
        let ran = Command::new("unshare")
            .args(["-Urm", "sh", "-c"])
            .arg(
                "cd \"$SAULE_OVERLAY\" && mount -t overlay overlay -o lowerdir=image,upperdir=disk/usr,workdir=work usr \\
                 || exit 77; exec \"$0\" --ignored --exact after::tests::inside_the_overlay",
            )
            .arg(std::env::current_exe().unwrap())
            .env("SAULE_OVERLAY", &root)
            .output();
        let Ok(ran) = ran else { return };
        let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
        if !said.contains("inside_the_overlay") {
            eprintln!("no overlay to be had here: {said}");
            return;
        }
        assert!(ran.status.success(), "{said}");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[ignore = "run by the test above, in its namespace"]
    fn inside_the_overlay() {
        let root = PathBuf::from(std::env::var_os("SAULE_OVERLAY").unwrap());
        let (usr, less) = (root.join("usr"), root.join("usr/less"));
        assert_eq!(fs::read_to_string(&less).unwrap(), "Ubuntu's");
        fs::remove_file(&less).unwrap();
        assert!(!less.exists(), "hidden with it");
        assert!(uncover(&root.join("disk/usr"), &usr, &[less, usr.join("never")]));
        // What a restart sees, and the kernel once it looks again.
        assert!(fs::symlink_metadata(root.join("disk/usr/less")).is_err());
    }

    #[test]
    fn a_link_to_what_is_gone_gives_its_place_to_another() {
        let (root, layout) = root("given");
        let mut db = Db::open(&layout.state());
        for (name, program) in [("nano", "/usr/bin/nano"), ("neovim", "/usr/bin/nvim")] {
            have(&mut db, name);
            file(&layout.place(Path::new(program)).unwrap(), "");
            keep_links(&layout, name, &[("/usr/bin/editor".into(), program.into())]).unwrap();
        }
        make_links(&layout, &db).unwrap();
        let editor = root.join("usr/bin/editor");
        assert_eq!(fs::read_link(&editor).unwrap(), Path::new("/usr/bin/nano"));
        // The program goes, its link stays behind (another package's now).
        fs::remove_file(root.join("usr/bin/nano")).unwrap();
        make_links(&layout, &db).unwrap();
        assert_eq!(fs::read_link(&editor).unwrap(), Path::new("/usr/bin/nvim"));
        // The person's own link is left, whatever it points at.
        fs::remove_file(&editor).unwrap();
        symlink("/usr/bin/mine", &editor).unwrap();
        make_links(&layout, &db).unwrap();
        assert_eq!(fs::read_link(&editor).unwrap(), Path::new("/usr/bin/mine"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_settings_file_is_renewed_until_the_person_changes_it() {
        let (root, layout) = root("settings");
        let said = [("/usr/lib/lo/main.xcd".to_string(), "/etc/lo/main.xcd".to_string())];
        let (own, at) = (root.join("usr/lib/lo/main.xcd"), root.join("etc/lo/main.xcd"));
        file(&own, "1");
        let copy = || {
            let mut settings = Settings::open(&layout);
            let made = copy_settings(&layout, &mut settings, &said);
            settings.save().unwrap();
            made
        };
        assert_eq!(copy(), [at.clone()]);
        assert_eq!(fs::read_to_string(&at).unwrap(), "1");
        file(&own, "2");
        assert_eq!(copy(), [at.clone()]);
        assert_eq!(fs::read_to_string(&at).unwrap(), "2");
        file(&at, "mine");
        file(&own, "3");
        assert!(copy().is_empty());
        assert_eq!(fs::read_to_string(&at).unwrap(), "mine");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_of_two_packages_goes_with_the_last() {
        let (root, layout) = root("owners");
        let mut db = Db::open(&layout.state());
        have(&mut db, "a");
        have(&mut db, "b");
        let (both, one) = (PathBuf::from("/usr/share/x"), PathBuf::from("/usr/share/y"));
        db.set_files("a", &[both.clone(), one.clone()]).unwrap();
        db.set_files("b", &[both.clone()]).unwrap();
        let mut owners = Owners::of(&db);
        assert!(owners.less(&one));
        assert!(!owners.less(&both));
        assert!(owners.less(&both));
        assert!(owners.less(Path::new("/usr/share/z")), "in no list");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn empty_folders_go_and_the_system_s_stay() {
        let (root, layout) = root("prune");
        let files = [root.join("usr/share/gimp/3.0/a"), root.join("usr/games/b"), root.join("opt/app/bin/c"), root.join("usr/share/kept/d")];
        for f in &files {
            file(f, "");
            fs::remove_file(f).unwrap();
        }
        file(&root.join("usr/share/kept/e"), "");
        prune(&layout, &files);
        assert!(!root.join("usr/share/gimp").exists());
        assert!(!root.join("opt/app").exists());
        for stays in ["usr/share", "usr/games", "opt", "usr/share/kept/e"] {
            assert!(root.join(stays).exists(), "{stays}");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn wine_s_zlib_is_marked_as_its_own() {
        let (root, layout) = root("wine");
        let from: Vec<u8> = (0..200u8).collect();
        let theirs = root.join("usr/x86_64-w64-mingw32/lib/zlib1.dll");
        file(&theirs, "");
        fs::write(&theirs, &from).unwrap();
        assert!(wine_zlib(&layout).is_empty(), "no Wine");
        let folder = root.join("usr/lib/x86_64-linux-gnu/wine/x86_64-windows");
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(wine_zlib(&layout), [folder.join("zlib1.dll")]);
        let made = fs::read(folder.join("zlib1.dll")).unwrap();
        assert_eq!((&made[..64], &made[96..]), (&from[..64], &from[96..]));
        assert_eq!(&made[64..96], b"Wine builtin DLL\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        assert!(wine_zlib(&layout).is_empty(), "made already");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn caches_are_made_for_what_was_touched() {
        let mut touched = Touched::default();
        touched.add(&[PathBuf::from("/usr/share/icons/breeze/places/22/folder.svg"), PathBuf::from("/usr/lib/libx.so.1")]);
        assert!(touched.libraries);
        assert!(touched.under(Path::new("/usr/share/icons/breeze")));
        assert!(!touched.under(Path::new("/usr/share/icons/bree")));
        let (root, _) = root("icons");
        for theme in ["breeze", "hicolor", "other"] {
            file(&root.join(theme).join("index.theme"), "");
        }
        let mut touched = Touched::default();
        touched.add(&[root.join("breeze/places/x.svg")]);
        assert_eq!(icon_themes(&root, &touched), ["breeze", "hicolor"]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_command_taken_away_leaves_no_link() {
        let (root, _) = root("unlink");
        fs::create_dir_all(root.join("bin")).unwrap();
        file(&root.join("data/vim"), "");
        std::os::unix::fs::symlink(root.join("data/slack"), root.join("bin/slack")).unwrap();
        std::os::unix::fs::symlink(root.join("data/vim"), root.join("bin/vim")).unwrap();
        file(&root.join("bin/ls"), "");
        let gone = ["/usr/bin/slack", "/usr/bin/vim", "/usr/bin/ls", "/usr/share/slack"].map(PathBuf::from);
        unlink_commands(&root, &gone);
        assert!(fs::symlink_metadata(root.join("bin/slack")).is_err());
        // Another package's now, and the system's own.
        assert!(root.join("bin/vim").exists() && root.join("bin/ls").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}

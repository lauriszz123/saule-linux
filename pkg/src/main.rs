//! pkg — Ubuntu's programs on Saule Linux.
//!
//! Saule Linux runs from memory; what is installed with pkg is kept on the
//! data disk, under /data/system, and init lays it over /usr when the
//! machine starts (init's `software.rs`). The packages are Ubuntu 26.04's
//! own, from its archive, made for the same libraries the system has.
//!
//!   pkg update                  read what the archive has now
//!   pkg search WORD…            packages whose name or summary has the words
//!   pkg show NAME               what a package is
//!   pkg list                    what is installed
//!   sudo pkg install NAME…      install, with what each needs
//!   sudo pkg remove NAME…       take away
//!   sudo pkg autoremove         take away what was needed only by what went
//!   sudo pkg upgrade            the newer version of everything installed
//!
//! And for building the system and installing it:
//!
//!   pkg fetch DIR NAME…         download NAME… and all they need into DIR,
//!                               with an index of them (and take away the
//!                               packages a fetch before left there)
//!   pkg install --from DIR …    install from such a DIR, without the network
//!                               (`--all` for all of it)
//!   --root ROOT                 work in ROOT (its usr, etc and var), not the
//!                               running system
//!   -y                          don't ask before going on
//!
//! What is checked: the archive's lists against the hashes in its Release
//! file, fetched over HTTPS from archive.ubuntu.com; each package against
//! the SHA-256 its list gives. The packages' own install scripts are not
//! run — they are written for Ubuntu's whole system — but the links they
//! make with `update-alternatives` are (`cc`, `editor`, …).

mod db;
mod deb;
mod index;
mod layout;
mod net;
mod resolve;

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

use db::{Db, Installed};
use index::{Index, Package};
use layout::Layout;

const RELEASE: &str = "resolute";
const SUITES: [&str; 3] = ["resolute", "resolute-updates", "resolute-security"];
const COMPONENTS: [&str; 2] = ["main", "universe"];

struct Options {
    root: Option<PathBuf>,
    from: Option<PathBuf>,
    yes: bool,
    all: bool,
    words: Vec<String>,
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        usage();
    };
    let mut options = Options {
        root: None,
        from: None,
        yes: false,
        all: false,
        words: Vec::new(),
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-y" | "--yes" => options.yes = true,
            "--all" => options.all = true,
            "--root" => options.root = args.next().map(PathBuf::from),
            "--from" => options.from = args.next().map(PathBuf::from),
            _ => options.words.push(arg),
        }
    }
    let layout = match &options.root {
        Some(root) => Layout::into(root),
        None => Layout::live(),
    };
    let result = match command.as_str() {
        "update" => update(&layout, true),
        "search" => search(&layout, &options.words),
        "show" => show(&layout, &options.words),
        "list" => list(&layout),
        "install" => install(&layout, &options),
        "remove" => remove(&layout, &options.words, options.yes),
        "autoremove" => autoremove(&layout, options.yes),
        "upgrade" => upgrade(&layout, options.yes),
        "fetch" => fetch(&layout, &options.words),
        "help" | "--help" | "-h" => usage(),
        other => {
            eprintln!("pkg: there is no command “{other}”.");
            usage();
        }
    };
    if let Err(error) = result {
        eprintln!("pkg: {error}");
        exit(1);
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: pkg update | search WORD… | show NAME | list\n       sudo pkg install NAME… | remove NAME… | autoremove | upgrade\n       pkg fetch DIR NAME… | install --from DIR [--all] [NAME…]\n       (--root ROOT to work in a folder, -y not to ask)"
    );
    exit(2);
}

/// Changing what is installed on the running system takes root.
fn need_root(layout: &Layout) -> io::Result<()> {
    // SAFETY: a plain system call.
    if layout.live && unsafe { libc::geteuid() } != 0 {
        return Err(io::Error::other("this changes the system: run it with sudo, as in “sudo pkg …”."));
    }
    if layout.live && !Path::new(layout::SYSTEM).parent().is_some_and(|d| d.join("system").exists()) {
        return Err(io::Error::other("there is no data disk to install on: install Saule Linux first."));
    }
    Ok(())
}

fn ask(question: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    print!("{question} [Y/n] ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer).is_err() {
        return false;
    }
    let answer = answer.trim().to_lowercase();
    answer.is_empty() || answer == "y" || answer == "yes"
}

fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} kB", (b / 1e3).max(1.0))
    }
}

// ---- the lists ---------------------------------------------------------

/// Read what the archive has, each list checked against its Release file.
fn update(layout: &Layout, say: bool) -> io::Result<()> {
    let lists = layout.state().join("lists");
    fs::create_dir_all(&lists)?;
    let mut all = String::new();
    for suite in SUITES {
        if say {
            println!("Reading {suite}…");
        }
        let release = String::from_utf8_lossy(&net::get(&format!("{}/dists/{suite}/InRelease", net::ARCHIVE))?).into_owned();
        for component in COMPONENTS {
            let wanted = format!("{component}/binary-amd64/Packages.gz");
            let Some(hash) = release_hash(&release, &wanted) else {
                return Err(io::Error::other(format!("{suite}'s Release does not list {wanted}")));
            };
            let packed = net::get(&format!("{}/dists/{suite}/{wanted}", net::ARCHIVE))?;
            if net::sha256(&packed) != hash {
                return Err(io::Error::other(format!("{suite} {component}'s list is not what its Release says")));
            }
            let text = String::from_utf8_lossy(&deb::unpacked("x.gz", &packed)?).into_owned();
            for p in index::parse(&text) {
                all.push_str(&index::compact(&p));
                all.push('\n');
            }
        }
    }
    let part = lists.join("index.part");
    fs::write(&part, all)?;
    fs::rename(part, lists.join("index"))?;
    if say {
        println!("Up to date.");
    }
    Ok(())
}

/// The SHA-256 a Release file gives for `path`.
fn release_hash(release: &str, path: &str) -> Option<String> {
    let mut in_sha = false;
    for line in release.lines() {
        if !line.starts_with(' ') {
            in_sha = line.starts_with("SHA256:");
            continue;
        }
        if in_sha {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() == 3 && f[2] == path {
                return Some(f[0].to_string());
            }
        }
    }
    None
}

fn load(file: &Path) -> io::Result<Index> {
    let text = fs::read_to_string(file).map_err(|_| io::Error::other("no list of packages yet: run “pkg update” first."))?;
    Ok(Index::from(text.lines().filter_map(index::uncompact)))
}

fn archive(layout: &Layout) -> io::Result<Index> {
    let file = layout.state().join("lists/index");
    if !file.exists() {
        update(layout, true)?;
    }
    load(&file)
}

fn search(layout: &Layout, words: &[String]) -> io::Result<()> {
    let index = archive(layout)?;
    let words: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let db = Db::open(&layout.state());
    let mut found: Vec<&Package> = index
        .packages
        .values()
        .filter(|p| {
            let text = format!("{} {}", p.name, p.summary).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str()))
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    for p in found.iter().take(200) {
        let mark = if db.installed.contains_key(&p.name) { " (installed)" } else { "" };
        println!("{:<28} {}{mark}", p.name, p.summary);
    }
    if found.len() > 200 {
        println!("…and {} more: say more words.", found.len() - 200);
    }
    Ok(())
}

fn show(layout: &Layout, words: &[String]) -> io::Result<()> {
    let index = archive(layout)?;
    let db = Db::open(&layout.state());
    for name in words {
        let Some(p) = index.get(name) else {
            println!("{name}: there is no such package.");
            continue;
        };
        println!("{} {}", p.name, p.version);
        println!("  {}", p.summary);
        println!("  Section: {}   Download: {}   On disk: {}", p.section, size(p.size), size(p.installed * 1024));
        if let Some(i) = db.installed.get(&p.name) {
            println!("  Installed: {}", i.version);
        }
    }
    Ok(())
}

fn list(layout: &Layout) -> io::Result<()> {
    let db = Db::open(&layout.state());
    for (name, i) in &db.installed {
        let how = if i.asked { "" } else { "  (needed by others)" };
        println!("{name:<28} {}{how}", i.version);
    }
    Ok(())
}

// ---- installing --------------------------------------------------------

fn install(layout: &Layout, options: &Options) -> io::Result<()> {
    if options.root.is_none() {
        need_root(layout)?;
    }
    let (index, source) = match &options.from {
        Some(dir) => (load(&dir.join("index"))?, Source::Folder(dir.clone())),
        None => (archive(layout)?, Source::Archive),
    };
    let mut db = Db::open(&layout.state());
    let have: HashSet<String> = db.installed.keys().cloned().collect();
    let wanted: Vec<String> = if options.all {
        let mut names: Vec<String> = index.packages.keys().cloned().collect();
        names.sort();
        names
    } else {
        options.words.clone()
    };
    if wanted.is_empty() {
        return Err(io::Error::other("say what to install."));
    }
    let plan = resolve::plan(&index, &have, &wanted);
    for name in &plan.missing {
        eprintln!("pkg: there is no package “{name}”: try “pkg search {name}”.");
    }
    if plan.order.is_empty() {
        println!("Nothing to install.");
        mark_asked(&mut db, &wanted)?;
        return Ok(());
    }
    let download: u64 = plan.order.iter().filter_map(|n| index.get(n)).map(|p| p.size).sum();
    let disk: u64 = plan.order.iter().filter_map(|n| index.get(n)).map(|p| p.installed * 1024).sum();
    let extra = plan.order.len().saturating_sub(wanted.len().min(plan.order.len()));
    println!(
        "To install: {} package{} ({} to download, {} on disk){}",
        plan.order.len(),
        if plan.order.len() == 1 { "" } else { "s" },
        size(download),
        size(disk),
        if extra > 0 { format!(", {extra} of them needed by what was asked for") } else { String::new() }
    );
    if !ask("Go on?", options.yes) {
        return Ok(());
    }
    let asked: HashSet<&String> = wanted.iter().collect();
    let mut libraries = false;
    for (i, name) in plan.order.iter().enumerate() {
        let Some(p) = index.get(name) else {
            continue;
        };
        println!("({}/{}) {} {}", i + 1, plan.order.len(), p.name, p.version);
        let bytes = source.bytes(layout, p)?;
        let made = put(layout, &bytes)?;
        libraries |= made.iter().any(|f| f.to_string_lossy().contains(".so"));
        db.set_files(&p.name, &made)?;
        db.installed.insert(
            p.name.clone(),
            Installed {
                version: p.version.clone(),
                asked: asked.contains(&p.name),
            },
        );
        db.save()?;
    }
    mark_asked(&mut db, &wanted)?;
    finish(layout, libraries);
    println!("Done.");
    Ok(())
}

fn mark_asked(db: &mut Db, wanted: &[String]) -> io::Result<()> {
    for name in wanted {
        if let Some(i) = db.installed.get_mut(name) {
            i.asked = true;
        }
    }
    db.save()
}

enum Source {
    Archive,
    Folder(PathBuf),
}

impl Source {
    /// The package's file, fetched (or found in the cache) and checked.
    fn bytes(&self, layout: &Layout, p: &Package) -> io::Result<Vec<u8>> {
        let name = Path::new(&p.filename).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let bytes = match self {
            Source::Folder(dir) => fs::read(dir.join(&name))?,
            Source::Archive => {
                let cached = layout.cache().join(&name);
                match fs::read(&cached) {
                    Ok(bytes) if net::sha256(&bytes) == p.sha256 => bytes,
                    _ => {
                        let bytes = net::get(&format!("{}/{}", net::ARCHIVE, p.filename))?;
                        let _ = fs::create_dir_all(layout.cache());
                        let _ = fs::write(&cached, &bytes);
                        bytes
                    }
                }
            }
        };
        if net::sha256(&bytes) != p.sha256 {
            return Err(io::Error::other(format!("{} is not what the archive says it is: not installed.", p.name)));
        }
        Ok(bytes)
    }
}

/// A package's files in their places, and the links its scripts make.
fn put(layout: &Layout, bytes: &[u8]) -> io::Result<Vec<PathBuf>> {
    let (control, data) = deb::open(bytes)?;
    let mut made = deb::unpack(&data, layout)?;
    if let Some(script) = deb::control_file(&control, "postinst") {
        for (link, path) in deb::alternatives(&script) {
            if let Some(at) = deb::alternative(layout, &link, &path) {
                made.push(at);
            }
        }
    }
    if layout.live {
        for file in &made {
            link_command(file);
        }
    }
    Ok(made)
}

/// A command in /usr/bin or /usr/sbin linked into /bin or /sbin, where
/// nothing is.
fn link_command(file: &Path) {
    for (from, into) in [("/usr/bin", "/bin"), ("/usr/sbin", "/sbin")] {
        if file.parent() == Some(Path::new(from)) {
            if let Some(name) = file.file_name() {
                let at = Path::new(into).join(name);
                if fs::symlink_metadata(&at).is_err() {
                    let _ = symlink(file, &at);
                }
            }
        }
    }
}

/// After installing on the running system: /etc and /opt given what was
/// put on the disk for them, and the libraries' cache made again.
fn finish(layout: &Layout, libraries: bool) {
    if !layout.live {
        return;
    }
    for (from, into) in [(&layout.etc, "/etc"), (&layout.opt, "/opt")] {
        if let Ok(entries) = fs::read_dir(from) {
            let _ = fs::create_dir_all(into);
            for entry in entries.flatten() {
                place(&entry.path(), &Path::new(into).join(entry.file_name()));
            }
        }
    }
    if libraries {
        let cache = layout.etc.join("ld.so.cache");
        for tool in ["/usr/sbin/ldconfig.real", "/usr/sbin/ldconfig"] {
            if Path::new(tool).exists() {
                let _ = Command::new(tool).arg("-C").arg(&cache).status();
                break;
            }
        }
        if fs::symlink_metadata("/etc/ld.so.cache").is_err() {
            let _ = symlink(&cache, "/etc/ld.so.cache");
        }
    }
    caches();
}

/// What was installed at `source` (on the data disk), at `at` (in /etc,
/// /opt), as init puts it there at each start (its `software.rs`): a
/// folder mounted there, so that a sandbox taking `/etc/fonts` into itself
/// takes the folder and not a link to the data disk, which it does not
/// have; a file linked. Where nothing is, or a link this made before that
/// mounting was done; anything else there is left.
fn place(source: &Path, at: &Path) {
    let folder = fs::symlink_metadata(source).is_ok_and(|m| m.is_dir());
    match fs::symlink_metadata(at) {
        Err(_) => {}
        Ok(meta) if folder && meta.file_type().is_symlink() && fs::read_link(at).is_ok_and(|to| to == source) => {
            if fs::remove_file(at).is_err() {
                return;
            }
        }
        Ok(_) => return,
    }
    if folder && fs::create_dir(at).is_ok() {
        if bind(source, at) {
            return;
        }
        let _ = fs::remove_dir(at);
    }
    let _ = symlink(source, at);
}

fn bind(from: &Path, at: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let (Ok(source), Ok(target)) = (
        std::ffi::CString::new(from.as_os_str().as_bytes()),
        std::ffi::CString::new(at.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    // SAFETY: NUL-terminated paths that outlive the call.
    unsafe {
        libc::mount(
            source.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND | libc::MS_REC,
            std::ptr::null(),
        ) == 0
    }
}

/// What Ubuntu's install scripts build from what packages put down
/// (their "triggers"), which pkg does not run: without the compiled
/// settings schemas a GTK app stops at once; without the others pictures,
/// icons, fonts and file types are not found. Each only where its tool and
/// its folder are, and quietly.
fn caches() {
    let lib = "/usr/lib/x86_64-linux-gnu";
    let pixbuf_query = format!("{lib}/gdk-pixbuf-2.0/gdk-pixbuf-query-loaders");
    let gio_modules = format!("{lib}/gio/modules");
    // GLib's own tools are where its library package puts them for its
    // triggers, and in /usr/bin where libglib2.0-bin is installed too.
    let glib = |tool: &str| {
        let own = format!("{lib}/glib-2.0/{tool}");
        if Path::new(&own).exists() { own } else { format!("/usr/bin/{tool}") }
    };
    let mut runs: Vec<(String, Vec<String>, &str)> = vec![
        (
            glib("glib-compile-schemas"),
            vec!["/usr/share/glib-2.0/schemas".into()],
            "/usr/share/glib-2.0/schemas",
        ),
        (pixbuf_query, vec!["--update-cache".into()], "/usr/lib/x86_64-linux-gnu/gdk-pixbuf-2.0/2.10.0"),
        (glib("gio-querymodules"), vec![gio_modules], "/usr/lib/x86_64-linux-gnu/gio/modules"),
        ("/usr/bin/update-mime-database".into(), vec!["/usr/share/mime".into()], "/usr/share/mime"),
        ("/usr/bin/fc-cache".into(), Vec::new(), "/usr/share/fonts"),
    ];
    for theme in ["hicolor", "Adwaita"] {
        let folder = format!("/usr/share/icons/{theme}");
        runs.push((
            "/usr/bin/gtk-update-icon-cache".into(),
            vec!["-q".into(), "-f".into(), "-t".into(), folder.clone()],
            if theme == "hicolor" { "/usr/share/icons/hicolor" } else { "/usr/share/icons/Adwaita" },
        ));
    }
    for (tool, args, needs) in runs {
        if Path::new(&tool).exists() && Path::new(needs).exists() {
            let _ = Command::new(&tool)
                .args(&args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

// ---- taking away -------------------------------------------------------

fn remove(layout: &Layout, names: &[String], yes: bool) -> io::Result<()> {
    need_root(layout)?;
    let mut db = Db::open(&layout.state());
    let gone: Vec<&String> = names.iter().filter(|n| db.installed.contains_key(*n)).collect();
    for name in names.iter().filter(|n| !db.installed.contains_key(*n)) {
        eprintln!("pkg: “{name}” is not installed.");
    }
    if gone.is_empty() {
        return Ok(());
    }
    if !ask(&format!("Remove {}?", gone.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")), yes) {
        return Ok(());
    }
    for name in gone {
        take_away(layout, &mut db, name)?;
        println!("Removed {name}.");
    }
    Ok(())
}

fn take_away(layout: &Layout, db: &mut Db, name: &str) -> io::Result<()> {
    for file in db.files(name) {
        // The person's own settings in /etc stay.
        if file.starts_with(&layout.etc) {
            continue;
        }
        let _ = fs::remove_file(&file);
        if layout.live {
            for into in ["/bin", "/sbin"] {
                if let Some(base) = file.file_name() {
                    let at = Path::new(into).join(base);
                    if fs::read_link(&at).ok().as_deref() == Some(file.as_path()) {
                        let _ = fs::remove_file(&at);
                    }
                }
            }
        }
    }
    db.forget(name);
    db.save()
}

/// What only what was taken away needed.
fn autoremove(layout: &Layout, yes: bool) -> io::Result<()> {
    need_root(layout)?;
    let mut db = Db::open(&layout.state());
    let index = archive(layout)?;
    let asked: Vec<String> = db.installed.iter().filter(|(_, i)| i.asked).map(|(n, _)| n.clone()).collect();
    let kept: HashSet<String> = resolve::plan(&index, &HashSet::new(), &asked).order.into_iter().collect();
    let unneeded: Vec<String> = db
        .installed
        .iter()
        .filter(|(n, i)| !i.asked && !kept.contains(*n))
        .map(|(n, _)| n.clone())
        .collect();
    if unneeded.is_empty() {
        println!("Nothing to remove.");
        return Ok(());
    }
    if !ask(&format!("Remove {} packages no longer needed?", unneeded.len()), yes) {
        return Ok(());
    }
    for name in unneeded {
        take_away(layout, &mut db, &name)?;
        println!("Removed {name}.");
    }
    Ok(())
}

fn upgrade(layout: &Layout, yes: bool) -> io::Result<()> {
    need_root(layout)?;
    update(layout, true)?;
    let index = archive(layout)?;
    let mut db = Db::open(&layout.state());
    let newer: Vec<String> = db
        .installed
        .iter()
        .filter(|(n, i)| index.get(n).is_some_and(|p| p.version != i.version))
        .map(|(n, _)| n.clone())
        .collect();
    if newer.is_empty() {
        println!("Everything is up to date.");
        return Ok(());
    }
    if !ask(&format!("Upgrade {} packages?", newer.len()), yes) {
        return Ok(());
    }
    let mut libraries = false;
    for name in newer {
        let Some(p) = index.get(&name) else {
            continue;
        };
        println!("{} {}", p.name, p.version);
        let before: HashSet<PathBuf> = db.files(&name).into_iter().collect();
        let bytes = Source::Archive.bytes(layout, p)?;
        let made = put(layout, &bytes)?;
        libraries |= made.iter().any(|f| f.to_string_lossy().contains(".so"));
        let now: HashSet<&PathBuf> = made.iter().collect();
        for old in before.iter().filter(|f| !now.contains(f) && !f.starts_with(&layout.etc)) {
            let _ = fs::remove_file(old);
        }
        db.set_files(&name, &made)?;
        let asked = db.installed.get(&name).is_some_and(|i| i.asked);
        db.installed.insert(name, Installed { version: p.version.clone(), asked });
        db.save()?;
    }
    finish(layout, libraries);
    println!("Done.");
    Ok(())
}

// ---- for building the system -------------------------------------------

/// Download `names` and all they need into `dir`, with an index of them,
/// for `install --from` to install without the network.
fn fetch(layout: &Layout, words: &[String]) -> io::Result<()> {
    let Some((dir, names)) = words.split_first() else {
        return Err(io::Error::other("say where to put them, and what."));
    };
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir)?;
    update(layout, false)?;
    let index = archive(layout)?;
    let plan = resolve::plan(&index, &HashSet::new(), names);
    for name in &plan.missing {
        return Err(io::Error::other(format!("there is no package “{name}” in {RELEASE}.")));
    }
    let mut lines = String::new();
    let mut total = 0;
    for name in &plan.order {
        let Some(p) = index.get(name) else {
            continue;
        };
        let bytes = Source::Archive.bytes(layout, p)?;
        let file = Path::new(&p.filename).file_name().map(|n| n.to_owned()).unwrap_or_default();
        fs::write(dir.join(file), &bytes)?;
        total += bytes.len() as u64;
        lines.push_str(&index::compact(p));
        lines.push('\n');
    }
    fs::write(dir.join("index"), lines)?;
    // What a list fetched before brought and this one does not.
    let kept: HashSet<String> = plan
        .order
        .iter()
        .filter_map(|n| index.get(n))
        .filter_map(|p| Path::new(&p.filename).file_name().map(|f| f.to_string_lossy().into_owned()))
        .collect();
    for entry in fs::read_dir(&dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".deb") && !kept.contains(&name) {
            let _ = fs::remove_file(entry.path());
        }
    }
    println!("{} packages, {} in {}", plan.order.len(), size(total), dir.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_s_hash_is_read_from_the_release() {
        let release = "Origin: Ubuntu\nMD5Sum:\n 00 1 main/binary-amd64/Packages.gz\nSHA256:\n aa 10 main/binary-amd64/Packages\n bb 5 main/binary-amd64/Packages.gz\n";
        assert_eq!(release_hash(release, "main/binary-amd64/Packages.gz").as_deref(), Some("bb"));
        assert_eq!(release_hash(release, "universe/binary-amd64/Packages.gz"), None);
    }
}

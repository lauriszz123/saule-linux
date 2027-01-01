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
//!   pkg mend                    do what an older pkg left undone of what is
//!                               installed (`mend.rs`; the service does)
//!   --root ROOT                 work in ROOT (its usr, etc and var), not the
//!                               running system
//!   -y                          don't ask before going on
//!   --progress                  with install and upgrade: how it goes, as
//!                               `progress …` lines (`Progress`)
//!
//! An app that is not in Ubuntu's archive (Claude, Chrome) is kept up to
//! date from its maker's own (`sources.rs`).
//!
//! What is checked: the archive's lists against the hashes in its Release
//! file, fetched over HTTPS from archive.ubuntu.com; each package against
//! the SHA-256 its list gives. The packages' own install scripts are not
//! run — they are written for Ubuntu's whole system — but what they put in
//! place is read from them (`script.rs`: `cc`, `editor`, `wine`), and the
//! caches they make are made (`after.rs`).

mod after;
mod certificates;
mod db;
mod deb;
mod face;
mod index;
mod layout;
mod mend;
mod net;
mod resolve;
mod script;
mod signed;
mod sources;

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{exit, Command};

use after::{Owners, Settings, Touched};
use db::{Db, Installed};
use index::{Index, Package};
use layout::Layout;

const RELEASE: &str = "resolute";
const SUITES: [&str; 3] = ["resolute", "resolute-updates", "resolute-security"];
/// Ubuntu's sections, as its own installs have them: multiverse among
/// them for what is free to give but not free software (RAR's unpacker,
/// which 7-Zip and Files need for a .rar).
const COMPONENTS: [&str; 3] = ["main", "universe", "multiverse"];

struct Options {
    root: Option<PathBuf>,
    from: Option<PathBuf>,
    yes: bool,
    all: bool,
    /// Machine-readable progress on standard output (`Progress`).
    progress: bool,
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
        progress: false,
        words: Vec::new(),
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-y" | "--yes" => options.yes = true,
            "--all" => options.all = true,
            "--progress" => options.progress = true,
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
        "files" => files_of(&layout, &options.words),
        "name" => name_of(&options.words),
        "about" => about(&options.words),
        "face" => face_of(&options.words),
        "still" => still(&layout, &options.words),
        "install" => install(&layout, &options),
        "remove" => remove(&layout, &options.words, options.yes),
        "autoremove" => autoremove(&layout, options.yes),
        "upgrade" => upgrade(&layout, &options.words, options.yes, options.progress),
        "outdated" => outdated(&layout),
        "mend" => mend::mend(&layout, &options),
        "fetch" => fetch(&layout, &options.words),
        "get" => get(&options.words),
        "download" => download(&options.words),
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
        "usage: pkg update | search WORD… | show NAME | list | outdated\n       sudo pkg install NAME… | remove NAME… | autoremove | upgrade [NAME…]\n       pkg files NAME | name FILE.deb | about FILE.deb
       sudo pkg install FILE.deb       (a downloaded package, and what it needs)
       pkg fetch DIR NAME… | install --from DIR [--all] [NAME…]\n       pkg get URL | download URL FILE\n       (--root ROOT to work in a folder, -y not to ask)"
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

/// Held while what is installed is being changed: two at once (the
/// Terminal's and the App Store's) would each write down only its own.
/// Let go of with what it gives; nothing where the disk is another system's.
fn hold(layout: &Layout) -> Option<fs::File> {
    use std::os::fd::AsRawFd;
    if !layout.live {
        return None;
    }
    fs::create_dir_all(layout.state()).ok()?;
    let file = fs::File::create(layout.state().join("lock")).ok()?;
    // SAFETY: a file that is open.
    let taken = |how: i32| unsafe { libc::flock(file.as_raw_fd(), how) } == 0;
    if !taken(libc::LOCK_EX | libc::LOCK_NB) {
        eprintln!("pkg: waiting for another installation to end.");
        while !taken(libc::LOCK_EX) {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return None;
            }
        }
    }
    Some(file)
}

fn ask(question: &str, yes: bool) -> bool {
    if yes {
        return true;
    }
    print!("{question} [Y/n] ");
    let _ = io::stdout().flush();
    let mut answer = String::new();
    // Nobody there to answer (the input ended) is no.
    if !matches!(io::stdin().lock().read_line(&mut answer), Ok(1..)) {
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
        // The archive is many servers, brought up to date one after
        // another: a Release from one and a list from another may not
        // match for a minute. Asked again, they do.
        let mut tries = 0;
        loop {
            tries += 1;
            match read_suite(&lists, suite) {
                Ok(text) => {
                    all.push_str(&text);
                    break;
                }
                Err(_) if tries < 4 => {
                    std::thread::sleep(std::time::Duration::from_secs(tries));
                }
                Err(error) => return Err(error),
            }
        }
    }
    let makers = sources::read(layout, &all, say);
    all.push_str(&makers);
    let part = lists.join("index.part");
    fs::write(&part, all)?;
    fs::rename(part, lists.join("index"))?;
    if say {
        println!("{}", waiting_said(waiting(layout)?));
    }
    Ok(())
}

/// How many of the installed packages the lists have a newer version of.
fn waiting(layout: &Layout) -> io::Result<usize> {
    let index = archive(layout)?;
    let db = Db::open(&layout.state());
    let newer = |(name, i): &(&String, &Installed)| index.get(name.as_str()).is_some_and(|p| sources::replaces(p, &i.version));
    Ok(db.installed.iter().filter(newer).count())
}

/// What `pkg update` ends with: the lists read are not the packages
/// brought up to date, and "Up to date." was taken for that.
fn waiting_said(count: usize) -> String {
    match count {
        0 => "Everything is up to date.".to_string(),
        1 => "1 package can be upgraded: sudo pkg upgrade".to_string(),
        n => format!("{n} packages can be upgraded: sudo pkg upgrade"),
    }
}

/// One suite's packages, compacted (`index::compact`), a line each. A
/// component whose list has the same hash as the last time is taken from
/// what was kept of it then, not downloaded and unpacked again: the
/// universe list alone is tens of megabytes to read through.
fn read_suite(lists: &Path, suite: &str) -> io::Result<String> {
    let release = String::from_utf8_lossy(&net::get(&format!("{}/dists/{suite}/InRelease", net::ARCHIVE))?).into_owned();
    let release = released(&release, suite)?;
    let mut out = String::new();
    for component in COMPONENTS {
        let wanted = format!("{component}/binary-amd64/Packages.gz");
        let Some(hash) = release_hash(&release, &wanted) else {
            return Err(io::Error::other(format!("{suite}'s Release does not list {wanted}")));
        };
        let kept = lists.join(format!("{suite}_{component}"));
        let kept_hash = lists.join(format!("{suite}_{component}.sha256"));
        if fs::read_to_string(&kept_hash).is_ok_and(|h| h.trim() == hash) {
            if let Ok(text) = fs::read_to_string(&kept) {
                out.push_str(&text);
                continue;
            }
        }
        // By its hash, as apt does: the archive keeps a list under that
        // name for as long as a Release names it. The plain name where
        // by-hash isn't offered.
        let by_hash = format!("{}/dists/{suite}/{component}/binary-amd64/by-hash/SHA256/{hash}", net::ARCHIVE);
        let packed = match net::get(&by_hash) {
            Ok(bytes) if net::sha256(&bytes) == hash => bytes,
            _ => net::get(&format!("{}/dists/{suite}/{wanted}", net::ARCHIVE))?,
        };
        if net::sha256(&packed) != hash {
            return Err(io::Error::other(format!("{suite} {component}'s list is not what its Release says")));
        }
        let text = String::from_utf8_lossy(&deb::unpacked("x.gz", &packed)?).into_owned();
        drop(packed);
        let mut compact = String::new();
        for p in index::parse(&text) {
            compact.push_str(&index::compact(&p));
            compact.push('\n');
        }
        drop(text);
        let part = kept.with_extension("part");
        fs::write(&part, &compact)?;
        fs::rename(&part, &kept)?;
        fs::write(&kept_hash, &hash)?;
        out.push_str(&compact);
    }
    Ok(out)
}

/// What Ubuntu signed as `suite`'s Release: not another's, an older
/// Ubuntu's say, which is Ubuntu's as well.
fn released(message: &str, suite: &str) -> io::Result<String> {
    signed::by_ubuntu(message)
        .filter(|release| release.lines().any(|line| line.strip_prefix("Suite: ") == Some(suite)))
        .ok_or_else(|| io::Error::other(format!("{suite}'s list is not signed by Ubuntu")))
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
    let mut index = load(&file)?;
    // And the packages installed from their files (Discord, Obsidian),
    // which no list has: what they need is needed all the same.
    index.add_missing(Db::open(&layout.state()).kept());
    Ok(index)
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
    let (mut index, source) = match &options.from {
        Some(dir) => (load(&dir.join("index"))?, Source::Folder(dir.clone())),
        None => (archive(layout)?, Source::Archive),
    };
    let mut db = Db::open(&layout.state());
    let mut have: HashSet<String> = db.installed.keys().cloned().collect();
    // A folder's packages (the stick's, or an update's: the web engine)
    // go in again where another version of them is installed, as
    // `upgrade` takes them from the archive: passed over, a newer web
    // engine an update brought was never installed.
    if options.from.is_some() {
        have.retain(|name| match (index.get(name), db.installed.get(name)) {
            (Some(p), Some(i)) => p.version == i.version,
            _ => true,
        });
    }
    let mut wanted: Vec<String> = if options.all {
        let mut names: Vec<String> = index.packages.keys().cloned().collect();
        names.sort();
        names
    } else {
        options.words.clone()
    };
    if wanted.is_empty() {
        return Err(io::Error::other("say what to install."));
    }
    // Packages given by their files (one downloaded): each installed from
    // its file, again where it is installed already (another version),
    // and what it needs from the archive.
    let mut files: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for word in wanted.iter_mut() {
        let path = PathBuf::from(&*word);
        if !word.ends_with(".deb") || !path.is_file() {
            continue;
        }
        let p = package_in(&path)
            .ok_or_else(|| io::Error::other(format!("{word} is not a package that can be installed.")))?;
        *word = p.name.clone();
        have.remove(&p.name);
        files.insert(p.name.clone(), path);
        index.packages.insert(p.name.clone(), p);
    }
    let plan = resolve::plan(&index, &have, &wanted);
    for name in &plan.missing {
        eprintln!("pkg: there is no package “{name}”: try “pkg search {name}”.");
    }
    for name in &wanted {
        if index.get(name).is_some_and(|p| resolve::snap_only(&p.version)) && plan.order.contains(name) {
            return Err(io::Error::other(format!(
                "Ubuntu has {name} only as a snap, which Saule Linux does not run. Look for it in the App Store."
            )));
        }
    }
    for (name, need) in &plan.unmet {
        eprintln!("pkg: {name} needs {need}, which is not to be had here: it may not start.");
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
    let _held = hold(layout);
    db = Db::open(&layout.state());
    let asked: HashSet<&String> = wanted.iter().collect();
    let mut touched = Touched::default();
    let mut settings = Settings::open(layout);
    // With `--progress`, each package's download and its unpacking said
    // as `Progress` lines (the App Store's ring), the whole by bytes.
    let mut told = Progress::new(options.progress);
    let count = plan.order.len();
    let mut before: u64 = 0;
    for (i, name) in plan.order.iter().enumerate() {
        let Some(p) = index.get(name) else {
            continue;
        };
        println!("({}/{}) {} {}", i + 1, count, p.name, p.version);
        let file = match files.get(name) {
            Some(file) => file.clone(),
            None => {
                told.say("downloading", i + 1, count, &p.name, 0, percent(before as f64, download as f64));
                source.file(layout, p)?
            }
        };
        before += p.size;
        told.say("installing", i + 1, count, &p.name, 0, percent(before as f64, download as f64));
        let made = put(layout, &file, &p.name, &mut settings)?;
        if !files.contains_key(name) {
            source.forget(layout, p);
        }
        touched.add(&made);
        db.set_files(&p.name, &made)?;
        if files.contains_key(name) {
            db.keep(p)?;
        }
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
    finish(layout, &db, touched)?;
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
    fn file(&self, layout: &Layout, p: &Package) -> io::Result<PathBuf> {
        self.file_counting(layout, p, &mut |_| {})
    }

    /// The package's control tar, from no more than the start of its file:
    /// not checked, as only the whole has a hash.
    fn head(&self, layout: &Layout, p: &Package) -> io::Result<Vec<u8>> {
        let mut bytes = 24 * 1024;
        loop {
            let head = match self {
                Source::Folder(_) => {
                    let mut head = Vec::new();
                    io::Read::read_to_end(&mut io::Read::take(fs::File::open(self.file(layout, p)?)?, bytes), &mut head)?;
                    head
                }
                Source::Archive => net::start_of(&address(p), bytes)?,
            };
            let whole = (head.len() as u64) < bytes;
            match deb::control_in(&head)? {
                Ok(control) => return Ok(control),
                Err(needed) if needed > bytes && !whole => bytes = needed,
                Err(_) => return Err(io::Error::other(format!("{}: its package is cut short.", p.name))),
            }
        }
    }

    /// The package's downloaded file let go of, once it is installed: a
    /// tablet's disk is small, and an upgrade downloads it again anyway.
    /// Kept only where installing it failed (`file` checks it).
    fn forget(&self, layout: &Layout, p: &Package) {
        if let Source::Archive = self {
            if let Some(name) = Path::new(&p.filename).file_name() {
                let _ = fs::remove_file(layout.cache().join(name));
            }
        }
    }

    /// As `file`, telling `on` how many of the package's bytes have come.
    /// Downloaded into the cache as it comes, not into memory.
    fn file_counting(&self, layout: &Layout, p: &Package, on: &mut dyn FnMut(u64)) -> io::Result<PathBuf> {
        let name = Path::new(&p.filename).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let wrong = || io::Error::other(format!("{} is not what the archive says it is: not installed.", p.name));
        match self {
            Source::Folder(dir) => {
                let path = dir.join(&name);
                if net::sha256_file(&path)? != p.sha256 {
                    return Err(wrong());
                }
                Ok(path)
            }
            Source::Archive => {
                let cached = layout.cache().join(&name);
                if net::sha256_file(&cached).is_ok_and(|hash| hash == p.sha256) {
                    return Ok(cached);
                }
                fs::create_dir_all(layout.cache())?;
                let hash = net::get_to(&address(p), &cached, &mut |done, _| on(done))?;
                if hash != p.sha256 {
                    let _ = fs::remove_file(&cached);
                    return Err(wrong());
                }
                Ok(cached)
            }
        }
    }
}

/// Where a package is downloaded from: Ubuntu's archive, or its maker's.
fn address(p: &Package) -> String {
    if sources::is_makers(p) {
        p.filename.clone()
    } else {
        format!("{}/{}", net::ARCHIVE, p.filename)
    }
}

/// The files an installed package put in place, a line each.
fn files_of(layout: &Layout, words: &[String]) -> io::Result<()> {
    let db = Db::open(&layout.state());
    for name in words {
        for file in db.files(name) {
            println!("{}", file.display());
        }
    }
    Ok(())
}

/// The name of the package in a file.
fn name_of(words: &[String]) -> io::Result<()> {
    for word in words {
        let p = package_in(Path::new(word)).ok_or_else(|| io::Error::other(format!("{word} is not a package.")))?;
        println!("{}", p.name);
    }
    Ok(())
}

/// What a downloaded package says of itself (its control file: name,
/// version, maker, size, description), for the App Store to show before
/// it is installed. Needs no root: it only reads the file.
fn about(words: &[String]) -> io::Result<()> {
    for word in words {
        print!("{}", about_text(Path::new(word)).ok_or_else(|| io::Error::other(format!("{word} is not a package.")))?);
    }
    Ok(())
}

/// `pkg face FILE.deb OUT.png`: the name of the package's app, and its
/// picture into OUT.png where it has one.
fn face_of(words: &[String]) -> io::Result<()> {
    let [file, out] = words else {
        usage();
    };
    let Some(face) = face::of(Path::new(file))? else {
        return Ok(());
    };
    println!("{}", face.name.replace('\n', " "));
    let Some((picture, svg)) = face.picture else {
        return Ok(());
    };
    let part = PathBuf::from(format!("{out}.part{}", if svg { ".svg" } else { "" }));
    fs::write(&part, picture)?;
    if svg {
        // Drawn by the bridge, which draws the installed apps'.
        let drawn = Command::new("saule-wayland").arg("--icon").arg(&part).arg(out).status();
        fs::remove_file(&part)?;
        return drawn.map(|_| ());
    }
    fs::rename(part, out)
}

/// Those of the packages `words` that no archive has: installed from a
/// file, and never updated.
fn still(layout: &Layout, words: &[String]) -> io::Result<()> {
    let index = load(&layout.state().join("lists/index"))?;
    for name in words.iter().filter(|name| index.get(name).is_none() && !sources::has(layout, name)) {
        println!("{name}");
    }
    Ok(())
}

fn about_text(path: &Path) -> Option<String> {
    let control = deb::control_of(path).ok()?;
    let text = deb::control_file(&control, "control")?;
    Some(format!("{}\n", text.trim_end()))
}

/// What a package's own file says it is: its name, version and needs.
fn package_in(path: &Path) -> Option<Package> {
    let control = deb::control_of(path).ok()?;
    let text = deb::control_file(&control, "control")?;
    // A file of its own is not in the archive's lists: it has no place
    // there, which `parse` takes a package's to have.
    let mut p = index::parse(&format!("{}\nFilename: -\n", text.trim_end())).into_iter().next()?;
    p.filename = String::new();
    Some(p)
}

/// The files of package `name` in their places, and what its script copies
/// into /etc, read from its file as they are unpacked. The links the script
/// makes are kept for `finish`.
fn put(layout: &Layout, file: &Path, name: &str, settings: &mut Settings) -> io::Result<Vec<PathBuf>> {
    let control = deb::control_of(file)?;
    let mut made = deb::unpack_file(file, layout, settings)?;
    let script = deb::control_file(&control, "postinst").unwrap_or_default();
    let said = script::read(&script);
    made.extend(after::copy_settings(layout, settings, &said.settings));
    settings.save()?;
    made.extend(after::put_icons(layout, &said.icons));
    made.extend(after::put_copies(layout, &said.copies));
    after::keep_links(layout, name, &said.links)?;
    if !script.is_empty() {
        sources::keep(layout, name, &script)?;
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

/// After installing or taking away: the links between packages made, and
/// on the running system /etc, /opt and /var given what was put on the disk
/// for them, and the caches made of what is there now.
fn finish(layout: &Layout, db: &Db, mut touched: Touched) -> io::Result<()> {
    after::uncover_live(layout, &touched.gone);
    let made = after::make_links(layout, db)?;
    touched.add(&made);
    let zlib = after::wine_zlib(layout);
    if !zlib.is_empty() {
        let mut files = db.files("libwine");
        files.extend(zlib.into_iter().filter(|made| !files.contains(made)).collect::<Vec<_>>());
        db.set_files("libwine", &files)?;
    }
    // Before /etc is linked: a first `ssl` in it is linked with the rest.
    if let Err(error) = certificates::gather(layout, &touched) {
        eprintln!("pkg: the certificates could not be gathered: {error}");
    }
    if !layout.live {
        return Ok(());
    }
    after::unlink_commands(Path::new("/"), &touched.gone);
    for file in &made {
        link_command(file);
    }
    for (from, into) in [(&layout.etc, "/etc"), (&layout.opt, "/opt")] {
        if let Ok(entries) = fs::read_dir(from) {
            let _ = fs::create_dir_all(into);
            for entry in entries.flatten() {
                place(&entry.path(), &Path::new(into).join(entry.file_name()));
            }
        }
    }
    // As init links them at each start: a package's folder in /var/lib is
    // where the package looks for it from now, not from the next start.
    for kept in ["lib", "cache"] {
        for entry in fs::read_dir(layout.var.join(kept)).into_iter().flatten().flatten() {
            let at = Path::new("/var").join(kept).join(entry.file_name());
            if fs::symlink_metadata(&at).is_err() {
                let _ = symlink(entry.path(), &at);
            }
        }
    }
    if touched.libraries {
        let cache = layout.etc.join("ld.so.cache");
        for tool in ["/usr/sbin/ldconfig.real", "/usr/sbin/ldconfig"] {
            if Path::new(tool).exists() {
                // Its complaints are of the system's own libraries, which
                // are files where a Debian system has links: nothing to
                // be done about, and not to bury what pkg says.
                let _ = Command::new(tool)
                    .arg("-C")
                    .arg(&cache)
                    .stderr(std::process::Stdio::null())
                    .status();
                break;
            }
        }
        if fs::symlink_metadata("/etc/ld.so.cache").is_err() {
            let _ = symlink(&cache, "/etc/ld.so.cache");
        }
    }
    after::caches(&touched);
    // The list of apps is made again when their folder changes (the
    // bridge's `apps.rs`): once more now, with every icon in its place.
    let share = layout.usr.join("share");
    if ["applications", "icons", "pixmaps"].iter().any(|folder| touched.under(&share.join(folder))) {
        if let Ok(folder) = fs::File::open(share.join("applications")) {
            let _ = folder.set_modified(std::time::SystemTime::now());
        }
        // And the App Store's own list (the system service's `apps.rs`):
        // an app taken away in the Terminal is no longer in it.
        let _ = fs::write("/run/saule/system/requests/pkg-apps", "apps look\n");
    }
    Ok(())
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
    let _held = hold(layout);
    db = Db::open(&layout.state());
    let (mut owners, mut touched) = (Owners::of(&db), Touched::default());
    for name in gone {
        take_away(layout, &mut db, name, &mut owners, &mut touched)?;
        println!("Removed {name}.");
    }
    finish(layout, &db, touched)
}

fn take_away(layout: &Layout, db: &mut Db, name: &str, owners: &mut Owners, touched: &mut Touched) -> io::Result<()> {
    let files = db.files(name);
    for file in &files {
        // The person's own settings in /etc stay.
        if file.starts_with(&layout.etc) || !owners.less(file) {
            continue;
        }
        let _ = fs::remove_file(file);
        touched.gone.push(file.clone());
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
    after::prune(layout, &files);
    if layout.live {
        let_go_of_opt(layout, &files);
    }
    touched.add(&files);
    after::forget_links(layout, name);
    sources::forget(layout, name);
    db.forget(name);
    db.save()
}

/// An app's folder in /opt, taken away on the disk, let go of where it is
/// mounted (`place`): what was open in it closes with its app.
fn let_go_of_opt(layout: &Layout, files: &[PathBuf]) {
    use std::os::unix::ffi::OsStrExt;
    let folders: HashSet<&std::ffi::OsStr> = files
        .iter()
        .filter_map(|file| file.strip_prefix(&layout.opt).ok()?.components().next())
        .map(|first| first.as_os_str())
        .collect();
    for name in folders {
        let at = Path::new("/opt").join(name);
        if layout.opt.join(name).exists() {
            continue;
        }
        if let Ok(target) = std::ffi::CString::new(at.as_os_str().as_bytes()) {
            // SAFETY: a NUL-terminated path that outlives the call.
            unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
        }
        let _ = fs::remove_dir(&at);
    }
}

/// What only what was taken away needed.
fn autoremove(layout: &Layout, yes: bool) -> io::Result<()> {
    need_root(layout)?;
    let mut db = Db::open(&layout.state());
    let index = archive(layout)?;
    let installed: HashSet<String> = db.installed.keys().cloned().collect();
    let asked: Vec<String> = db.installed.iter().filter(|(_, i)| i.asked).map(|(n, _)| n.clone()).collect();
    let (kept, mut unknown) = resolve::in_use(&index, &installed, &asked);
    // The system's own (`saule-webkit`) are in no list either; what they
    // need is asked for by name (config/packages.list).
    unknown.retain(|name| !name.starts_with("saule-"));
    // One installed from a file before pkg kept what those need: taking
    // away what nothing seems to need would break it.
    if !unknown.is_empty() {
        println!("Nothing to remove: what {} needs is not known. Install it again to change that.", unknown.join(", "));
        return Ok(());
    }
    let unneeded: Vec<String> = installed.into_iter().filter(|n| !kept.contains(n)).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    if unneeded.is_empty() {
        println!("Nothing to remove.");
        return Ok(());
    }
    if !ask(&format!("Remove {} packages no longer needed?", unneeded.len()), yes) {
        return Ok(());
    }
    let _held = hold(layout);
    db = Db::open(&layout.state());
    let (mut owners, mut touched) = (Owners::of(&db), Touched::default());
    for name in unneeded {
        take_away(layout, &mut db, &name, &mut owners, &mut touched)?;
        println!("Removed {name}.");
    }
    finish(layout, &db, touched)
}

/// The packages installed that the archive has another version of, as
/// of the last `pkg update`, one a line: name, version installed,
/// version in the archive, bytes to download, and what it is, between
/// tabs. For Settings' Software Update (saule-system's packages.rs).
///
/// After them, what the installed packages need that is not installed
/// (a new version installed by an older pkg, which did not look): with
/// no version installed, an empty field.
fn outdated(layout: &Layout) -> io::Result<()> {
    let index = archive(layout)?;
    let db = Db::open(&layout.state());
    for (name, i) in &db.installed {
        if let Some(p) = index.get(name).filter(|p| sources::replaces(p, &i.version)) {
            let summary = p.summary.replace(['\t', '\n'], " ");
            println!("{name}\t{}\t{}\t{}\t{summary}", i.version, p.version, p.size);
        }
    }
    for name in missing(&index, &db) {
        if let Some(p) = index.get(&name) {
            let summary = p.summary.replace(['\t', '\n'], " ");
            println!("{name}\t\t{}\t{}\t{summary}", p.version, p.size);
        }
    }
    Ok(())
}

/// What the installed packages, as the archive has them now, need and
/// do not have.
fn missing(index: &Index, db: &Db) -> Vec<String> {
    let installed: HashSet<String> = db.installed.keys().cloned().collect();
    let all: Vec<String> = db.installed.keys().cloned().collect();
    resolve::needed_by(index, &installed, &all)
}

/// Every package the archive has another version of, or only those of
/// them in `only`. With `progress`, how it goes as `Progress` lines.
fn upgrade(layout: &Layout, only: &[String], yes: bool, progress: bool) -> io::Result<()> {
    need_root(layout)?;
    let mut told = Progress::new(progress);
    told.say("preparing", 0, 0, "-", 0, 0);
    // The lists as they were last read, when they can't be read again
    // now: what was found out of date then is still worth installing.
    if let Err(error) = update(layout, !progress) {
        if !layout.state().join("lists/index").exists() {
            return Err(error);
        }
        eprintln!("pkg: {error}; going on with the lists read before.");
    }
    let index = archive(layout)?;
    let mut db = Db::open(&layout.state());
    let outdated: HashSet<String> = db
        .installed
        .iter()
        .filter(|(n, i)| index.get(n).is_some_and(|p| sources::replaces(p, &i.version)))
        .map(|(n, _)| n.clone())
        .collect();
    // Those chosen, with the upgrades they need; or all of them.
    let newer: Vec<String> = if only.is_empty() {
        let mut all: Vec<String> = outdated.iter().cloned().collect();
        all.sort();
        all
    } else {
        resolve::with_needs(&index, &outdated, only)
    };
    // And what they, and everything else installed, need and don't have:
    // installed first, before what needs it.
    let installed: HashSet<String> = db.installed.keys().cloned().collect();
    let mut of: Vec<String> = db.installed.keys().cloned().collect();
    of.extend(newer.iter().cloned());
    let fresh = resolve::needed_by(&index, &installed, &of);
    if newer.is_empty() && fresh.is_empty() {
        if !progress {
            println!("Everything is up to date.");
        }
        return Ok(());
    }
    let question = if fresh.is_empty() {
        format!("Upgrade {} packages?", newer.len())
    } else {
        format!("Upgrade {} packages, and install {} they need?", newer.len(), fresh.len())
    };
    if !ask(&question, yes) {
        return Ok(());
    }
    let _held = hold(layout);
    db = Db::open(&layout.state());
    let newer: Vec<String> = fresh.iter().cloned().chain(newer).collect();
    // How far along, by bytes: each package's download, and a quarter as
    // much again for putting it in place.
    let weight = |p: &Package| p.size.max(1) as f64 * 1.25;
    let all: f64 = newer.iter().filter_map(|n| index.get(n)).map(weight).sum::<f64>().max(1.0);
    let mut before_this = 0.0;
    let count = newer.len();
    let (mut owners, mut touched) = (Owners::of(&db), Touched::default());
    let mut settings = Settings::open(layout);
    for (i, name) in newer.into_iter().enumerate() {
        let Some(p) = index.get(&name) else {
            continue;
        };
        if !progress {
            println!("{} {}", p.name, p.version);
        }
        let size = p.size.max(1) as f64;
        told.say("downloading", i + 1, count, &name, 0, percent(before_this, all));
        let before = db.files(&name);
        let file = Source::Archive.file_counting(layout, p, &mut |done| {
            let done = (done as f64).min(size);
            told.say("downloading", i + 1, count, &name, percent(done, size), percent(before_this + done, all));
        })?;
        told.say("installing", i + 1, count, &name, 100, percent(before_this + size, all));
        let made = put(layout, &file, &name, &mut settings)?;
        Source::Archive.forget(layout, p);
        // What the new version does not have goes, unless another package
        // has it now.
        owners.add(&made);
        for old in &before {
            if owners.less(old) && !old.starts_with(&layout.etc) {
                let _ = fs::remove_file(old);
                touched.gone.push(old.clone());
            }
        }
        touched.add(&made);
        touched.add(&before);
        after::prune(layout, &before);
        db.set_files(&name, &made)?;
        let asked = db.installed.get(&name).is_some_and(|i| i.asked);
        db.installed.insert(name, Installed { version: p.version.clone(), asked });
        db.save()?;
        before_this += weight(p);
    }
    told.say("finishing", count, count, "-", 100, 99);
    finish(layout, &db, touched)?;
    if !progress {
        println!("Done.");
    }
    Ok(())
}

fn percent(part: f64, whole: f64) -> u32 {
    ((part / whole.max(1.0)) * 100.0).clamp(0.0, 100.0) as u32
}

/// How an upgrade goes, for Settings (saule-system's packages.rs), one
/// line each time any of it changes:
///
///   progress STAGE INDEX COUNT NAME PERCENT ALL
///
/// STAGE is preparing (reading the lists), downloading, installing or
/// finishing; INDEX of COUNT the package NAME; PERCENT how far that one
/// is, ALL how far the whole is.
struct Progress {
    on: bool,
    last: String,
}

impl Progress {
    fn new(on: bool) -> Progress {
        Progress { on, last: String::new() }
    }

    fn say(&mut self, stage: &str, index: usize, count: usize, name: &str, one: u32, all: u32) {
        if !self.on {
            return;
        }
        let line = format!("progress {stage} {index} {count} {name} {one} {all}");
        if line != self.last {
            println!("{line}");
            let _ = io::stdout().flush();
            self.last = line;
        }
    }
}

// ---- for building the system -------------------------------------------

/// Download `names` and all they need into `dir`, with an index of them,
/// for `install --from` to install without the network.
/// `pkg get URL`: what is at `URL` (over HTTPS, its certificate checked),
/// printed. What Software Update reads a release's note with
/// (saule-system's `update.rs`).
fn get(words: &[String]) -> io::Result<()> {
    let [url] = words else {
        return Err(io::Error::other("say what to get: pkg get URL"));
    };
    io::stdout().write_all(&net::get(url)?)?;
    Ok(())
}

/// `pkg download URL FILE`: what is at `URL`, written to `FILE` as it
/// comes (whole, or not at all), saying how far along it is on a line
/// each percent (`progress DONE TOTAL`) and, at the end, its SHA-256
/// (`sha256 HEX`). How a system update is downloaded.
fn download(words: &[String]) -> io::Result<()> {
    let [url, file] = words else {
        return Err(io::Error::other("say what to download and where: pkg download URL FILE"));
    };
    let to = PathBuf::from(file);
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut said = u64::MAX;
    let hash = net::get_to(url, &to, &mut |done, total| {
        let percent = if total > 0 { done * 100 / total } else { 0 };
        if percent != said {
            said = percent;
            println!("progress {done} {total}");
            let _ = io::stdout().flush();
        }
    })?;
    println!("sha256 {hash}");
    Ok(())
}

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
        let from = Source::Archive.file(layout, p)?;
        let file = Path::new(&p.filename).file_name().map(|n| n.to_owned()).unwrap_or_default();
        total += fs::copy(&from, dir.join(file))?;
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
    fn an_update_of_the_lists_says_what_is_waiting() {
        assert_eq!(waiting_said(0), "Everything is up to date.");
        assert_eq!(waiting_said(1), "1 package can be upgraded: sudo pkg upgrade");
        assert!(waiting_said(3).starts_with("3 packages can be upgraded"));
    }

    /// A package file of `control`, as dpkg-deb makes one (an ar of
    /// debian-binary, control.tar.gz and data.tar).
    fn package_file(control: &str) -> PathBuf {
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let mut header = tar::Header::new_gnu();
            header.set_size(control.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, "./control", control.as_bytes()).unwrap();
            builder.finish().unwrap();
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        io::Write::write_all(&mut gz, &tar_bytes).unwrap();
        let control_gz = gz.finish().unwrap();
        let mut ar = b"!<arch>\n".to_vec();
        for (name, body) in [("debian-binary", b"2.0\n".to_vec()), ("control.tar.gz", control_gz), ("data.tar", vec![0u8; 1024])] {
            ar.extend(format!("{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", name, 0, 0, 0, 100644, body.len()).bytes());
            ar.extend_from_slice(&body);
            if body.len() % 2 == 1 {
                ar.push(b'\n');
            }
        }
        // A file of its own for each: tests run several at once.
        static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let count = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("pkg-about-{}-{count}.deb", std::process::id()));
        fs::write(&path, ar).unwrap();
        path
    }

    #[test]
    fn a_downloaded_package_says_what_it_is() {
        let control = "Package: stremio\nVersion: 4.4.168-1\nMaintainer: Smart Code <a@b.c>\nInstalled-Size: 2048\nDescription: Watch videos\n Movies and series.\n";
        let path = package_file(control);
        assert_eq!(about_text(&path).as_deref(), Some(control));
        assert_eq!(package_in(&path).map(|p| p.name).as_deref(), Some("stremio"));
        fs::write(&path, b"not a package").unwrap();
        assert_eq!(about_text(&path), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn two_changes_of_what_is_installed_take_turns() {
        let root = std::env::temp_dir().join(format!("pkg-lock-{}", std::process::id()));
        let layout = Layout { live: true, ..Layout::into(&root) };
        let held = hold(&layout);
        assert!(held.is_some());
        let (said, heard) = std::sync::mpsc::channel();
        let other = layout.clone();
        std::thread::spawn(move || said.send(hold(&other).is_some()));
        assert!(heard.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "waits");
        drop(held);
        assert_eq!(heard.recv_timeout(std::time::Duration::from_secs(5)), Ok(true));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_package_s_script_is_read_from_the_start_of_its_file() {
        let path = package_file("Package: wine\nVersion: 1\n");
        let whole = fs::read(&path).unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(deb::control_in(&whole[..70]).unwrap(), Err(132), "the next member's line");
        let needed = deb::control_in(&whole[..200]).unwrap().unwrap_err() as usize;
        assert!(needed < whole.len());
        let control = deb::control_in(&whole[..needed]).unwrap().unwrap();
        assert!(deb::control_file(&control, "control").unwrap().contains("wine"));
        assert!(deb::control_in(b"<html>").is_err());
    }

    #[test]
    fn a_list_s_hash_is_read_from_the_release() {
        let release = "Origin: Ubuntu\nMD5Sum:\n 00 1 main/binary-amd64/Packages.gz\nSHA256:\n aa 10 main/binary-amd64/Packages\n bb 5 main/binary-amd64/Packages.gz\n";
        assert_eq!(release_hash(release, "main/binary-amd64/Packages.gz").as_deref(), Some("bb"));
        assert_eq!(release_hash(release, "universe/binary-amd64/Packages.gz"), None);
    }
}

//! The Linux apps there are to open: those a package installed a desktop
//! entry for (`/usr/share/applications/NAME.desktop`, and the person's
//! own in `~/.local/share/applications`), that are apps with windows of
//! their own (not hidden, not run in a terminal). Opened as their entry
//! says, from here, so that they find this bridge.

use std::fs;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct App {
    /// The entry's file name without `.desktop`: `org.gnome.Epiphany`.
    pub id: String,
    pub name: String,
    pub exec: String,
    /// What its windows call their app, where that is not its entry's
    /// name (`StartupWMClass`).
    pub class: String,
    /// The icon it ships with, by name or as a file (`Icon`).
    pub icon: String,
    /// Its entry says it is a game (`Categories=…Game…`): a launcher's
    /// (Epic Games', the Recomp launcher) or a game's own.
    pub game: bool,
    /// It has a shell in it: a terminal, or what programs are written in
    /// (`Categories=…TerminalEmulator…`, `…Development…`).
    pub shell: bool,
    /// The links it opens (`claude` for `claude://…`), as its entry says
    /// (`MimeType=x-scheme-handler/claude;`).
    pub links: Vec<String>,
    /// The kinds of file it says it opens (`application/pdf`).
    pub kinds: Vec<String>,
    /// Whether it is among the apps to find: an entry only for an app's
    /// links (`code-url-handler`) says `NoDisplay`, and one for another
    /// desktop's own (KDE's settings) names that desktop.
    pub listed: bool,
    /// The folder it runs in, where its entry says one (`Path`): a game
    /// that finds its files beside it.
    pub folder: String,
    /// The program without which the entry is for nothing (`TryExec`).
    pub needs: String,
    /// Its entry is in the person's home, where any app can write one.
    pub home: bool,
}

/// The app whose windows say they are `app_id`: by its desktop entry's
/// name, or the class it says its windows have.
pub fn of_window(app_id: &str) -> Option<App> {
    if app_id.is_empty() {
        return None;
    }
    let all = installed_all();
    all.into_iter().find(|app| {
        app.id.eq_ignore_ascii_case(app_id) || (!app.class.is_empty() && app.class.eq_ignore_ascii_case(app_id))
    })
}

/// The Flathub app a process runs in, by the id Flatpak gives it
/// (`org.srb2.SRB2`): its sandbox's `/.flatpak-info`, as Flatpak's own
/// portals tell its apps apart. For a window whose `app_id` names no app:
/// SDL's games say their program's name (`lsdlsrb2`), which showed in the
/// Dock as a letter with an empty menu (saule-linux#117).
pub fn flatpak_of(pid: i32) -> Option<String> {
    let info = fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info")).ok()?;
    flatpak_id(&info)
}

/// What the programs of an app opened here are told: its entry's id.
const OPENED_AS: &str = "SAULE_APP";

/// What every app opened here is told: which it is, and that it has no
/// terminal. With the console's name (`linux`, which init starts programs
/// with) a shell that an app runs to read the person's settings takes
/// itself to be in one: Visual Studio Code's opened tmux, and failed.
fn told(app: &App) -> [(&'static str, String); 2] {
    [(OPENED_AS, app.id.clone()), ("TERM", "dumb".into())]
}

/// The app a process was opened as, or what opened it was: for a window
/// that goes by a name no entry knows (Java's, by its program's first
/// class: `by-gdev-Main` is TLauncher). By its group (`apart.rs`), and
/// without one by what it was told.
pub fn opened_as(pid: i32) -> Option<App> {
    let mut all = installed_all();
    if let Some(id) = crate::apart::called(pid) {
        let at = all.iter().position(|app| crate::apart::app(&app.id, false).strip_prefix("linux.") == Some(id.as_str()))?;
        return Some(all.swap_remove(at));
    }
    let said = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
    if let Some(id) = opened_in(&said) {
        return all.into_iter().find(|app| app.id == id);
    }
    // Chromium's write over what they were told: by their program.
    let program = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    run_by(&program, all)
}

/// The id an app is known by (`apart.rs`), among all the entries. An app may
/// have a second entry that no list shows, for its links or its name among
/// portals (`code-url-handler`, Chrome's `com.google.Chrome`): opened by
/// either, it is one app, with one answer about the microphone and one set of
/// passwords. Not so in the person's home, where any app writes entries.
pub fn known_as<'a>(app: &'a App, all: &'a [App]) -> &'a str {
    if app.listed || app.home || app.icon.is_empty() {
        return &app.id;
    }
    let program = |app: &App| words(&app.exec, None).into_iter().next();
    let same = |other: &&App| other.listed && !other.home && other.icon == app.icon && program(other) == program(app);
    all.iter().filter(same).map(|other| other.id.as_str()).min().unwrap_or(&app.id)
}

/// The one app `program` is the program of; none where several are
/// (Python's).
fn run_by(program: &Path, all: Vec<App>) -> Option<App> {
    let runs = |app: &App| {
        let its = words(&app.exec, None).into_iter().next().and_then(|its| found(&its)?.canonicalize().ok());
        its.as_deref() == Some(program)
    };
    let mut its = all.into_iter().filter(runs);
    its.next().filter(|_| its.next().is_none())
}

fn opened_in(environ: &[u8]) -> Option<String> {
    let mut said = environ.split(|byte| *byte == 0).filter_map(|one| std::str::from_utf8(one).ok());
    said.find_map(|one| one.strip_prefix(OPENED_AS)?.strip_prefix('=').map(str::to_string))
}

/// The `name` in `.flatpak-info`'s `[Application]` section.
fn flatpak_id(info: &str) -> Option<String> {
    let mut section = "";
    for line in info.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
            continue;
        }
        if section != "[Application]" {
            continue;
        }
        if let Some(name) = line.strip_prefix("name=") {
            let name = name.trim();
            let plain = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
            return plain.then(|| name.to_string());
        }
    }
    None
}

/// Where Flatpak puts the entries and icons of what it installed, for
/// everyone and, in the person's `home`, for one: the App Store links its
/// apps' to the others', `flatpak install` in the Terminal does not.
pub(crate) fn flatpak_shares(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from("/var/lib/flatpak/exports/share")];
    out.extend(home.map(|home| home.join(".local/share/flatpak/exports/share")));
    out
}

fn folders() -> Vec<PathBuf> {
    folders_of(std::env::var_os("HOME").as_deref().map(Path::new))
}

/// A later one's entry is taken over an earlier's of the same name.
fn folders_of(home: Option<&Path>) -> Vec<PathBuf> {
    let mut shares = flatpak_shares(home);
    shares.extend(["/usr/share", "/usr/local/share"].map(PathBuf::from));
    shares.extend(home.map(|home| home.join(".local/share")));
    shares.into_iter().map(|share| share.join("applications")).collect()
}

/// Where the apps there are are said for the window manager, which cannot
/// reach this bridge's service (it is another account) and lists them in
/// its search (Spotlight) and Dock: a line each, the entry's name, the
/// app's and its icon rendered as a PNG (`icons.rs`; empty where it has
/// none), tabs between. In /tmp, which every account can read, as the
/// window manager's look is for the apps.
pub const LIST: &str = "/tmp/saule-linux-apps";

/// Where programs come and go: an entry that is there all along counts
/// only with its program (`needs`; Wine's, which is in the image).
const PROGRAMS: &str = "/usr/bin";

/// What is watched: the folders the apps are in, and the programs'.
fn watched() -> Vec<PathBuf> {
    let mut out = folders();
    out.push(PathBuf::from(PROGRAMS));
    out
}

/// When they last changed, as last looked.
fn changed_at() -> Vec<Option<std::time::SystemTime>> {
    changed_of(&folders(), Path::new(PROGRAMS))
}

fn changed_of(folders: &[PathBuf], programs: &Path) -> Vec<Option<std::time::SystemTime>> {
    let mut out: Vec<_> = folders.iter().map(|folder| folder_changed(folder)).collect();
    out.push(fs::metadata(programs).and_then(|m| m.modified()).ok());
    out
}

/// When `folder` last changed, or an entry in it did: one written again
/// where it is (an app's update of its own) leaves the folder as it was.
fn folder_changed(folder: &Path) -> Option<std::time::SystemTime> {
    let changed = |at: &Path| fs::metadata(at).and_then(|m| m.modified()).ok();
    let own = changed(folder)?;
    let entries = fs::read_dir(folder).ok()?.flatten().filter_map(|entry| changed(&entry.path()));
    Some(entries.fold(own, std::cmp::max))
}

/// What tells that the apps there are may have changed.
pub struct Watch {
    fd: Option<OwnedFd>,
    /// When they are to be looked at: a moment after it is told, as an app
    /// being installed is many files.
    due: Option<Instant>,
}

const SETTLED: Duration = Duration::from_millis(700);
/// How often they are looked at besides: the folders may be put away under
/// others, which nobody is told of.
const AT_LEAST: Duration = Duration::from_secs(300);

impl Watch {
    pub fn new() -> Watch {
        let mut watch = Watch { fd: None, due: Some(Instant::now()) };
        watch.over(&watched());
        watch
    }

    /// Watch `folders`, or what they would be made in.
    fn over(&mut self, folders: &[PathBuf]) {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        // SAFETY: a plain system call; the descriptor is new and ours.
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return;
        }
        // SAFETY: as above.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let made = libc::IN_CREATE | libc::IN_MOVED_TO;
        let changed = made | libc::IN_CLOSE_WRITE | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_MOVE_SELF;
        for folder in folders {
            let Some(there) = folder.ancestors().find(|path| path.is_dir()) else {
                continue;
            };
            let Ok(path) = std::ffi::CString::new(there.as_os_str().as_bytes()) else {
                continue;
            };
            let what = libc::IN_ONLYDIR | if there == folder { changed } else { made };
            // SAFETY: a plain system call, given a path that ends.
            unsafe { libc::inotify_add_watch(fd.as_raw_fd(), path.as_ptr(), what) };
        }
        self.fd = Some(fd);
    }

    pub fn fd(&self) -> Option<i32> {
        self.fd.as_ref().map(|fd| fd.as_raw_fd())
    }

    pub fn wait_ms(&self) -> i32 {
        self.due.map_or(-1, |due| due.saturating_duration_since(Instant::now()).as_millis() as i32 + 1)
    }

    /// Whether the folders are to be looked at now.
    pub fn due(&mut self) -> bool {
        self.due_in(&watched())
    }

    fn due_in(&mut self, folders: &[PathBuf]) -> bool {
        let mut said = [0u8; 4096];
        let mut any = false;
        while self.fd.as_ref().is_some_and(|fd| {
            // SAFETY: `said` is as long as said, and the descriptor does not wait.
            unsafe { libc::read(fd.as_raw_fd(), said.as_mut_ptr().cast(), said.len()) > 0 }
        }) {
            any = true;
        }
        let soon = Instant::now() + SETTLED;
        if any && self.due.is_none_or(|due| due > soon) {
            self.due = Some(soon);
        }
        if self.due.is_none_or(|due| Instant::now() < due) {
            return false;
        }
        self.due = Some(Instant::now() + AT_LEAST);
        // One made since is watched itself from now on.
        self.over(folders);
        true
    }
}

/// Whether an app came with the system's own tools, and nobody asked for
/// it: found by its name, but not put on a tablet's home screen.
pub fn of_the_system(id: &str) -> bool {
    id == "mpv" || id.starts_with("display-im")
}

/// Say the apps there are in `LIST` when they may have changed (`seen`
/// is when the folders had changed as of the last time).
pub fn tell(seen: &mut Vec<Option<std::time::SystemTime>>) {
    let now = changed_at();
    if *seen == now && Path::new(LIST).exists() {
        return;
    }
    *seen = now;
    let text: String = installed()
        .iter()
        .map(|app| {
            let icon = crate::icons::rendered(&app.id, &app.icon).map(|p| p.display().to_string()).unwrap_or_default();
            let from = if of_the_system(&app.id) { "system" } else { "" };
            format!("{}\t{}\t{}\t{from}\n", app.id, app.name, icon)
        })
        .collect();
    let part = format!("{LIST}.{}", std::process::id());
    if fs::write(&part, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
        let _ = fs::rename(&part, LIST);
    }
    crate::links::tell();
}

/// Every app there is, by name, a later folder's entry over an earlier's:
/// those that can open a window here.
pub fn installed() -> Vec<App> {
    installed_all().into_iter().filter(|app| draws_here(&app.exec)).collect()
}

fn installed_all() -> Vec<App> {
    entries().into_iter().filter(|app| app.listed).collect()
}

/// Those with an entry only for their links among them.
pub fn entries() -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for folder in folders() {
        let in_home = home.as_ref().is_some_and(|home| folder.starts_with(home));
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "desktop") {
                continue;
            }
            let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                continue;
            };
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            apps.retain(|app| app.id != id);
            if let Some(app) = parse(&id, &text).filter(|app| app.needs.is_empty() || found(&app.needs).is_some_and(|at| at.exists())) {
                apps.push(App { home: in_home, ..app });
            }
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The app a desktop entry describes, if it is one with a window.
pub fn parse(id: &str, text: &str) -> Option<App> {
    let mut in_entry = false;
    let mut name = None;
    let mut exec = None;
    let mut kind = None;
    let mut class = String::new();
    let mut icon = String::new();
    let mut game = false;
    let mut shell = false;
    let mut hidden = false;
    let mut listed = true;
    let mut links = Vec::new();
    let mut opened: Vec<String> = Vec::new();
    let mut folder = String::new();
    let mut needs = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" => name = Some(value.trim().to_string()),
            "Exec" => exec = Some(value.trim().to_string()),
            "Type" => kind = Some(value.trim().to_string()),
            "StartupWMClass" => class = value.trim().to_string(),
            "Icon" => icon = value.trim().to_string(),
            "Categories" => {
                let is = |name: &str| value.split(';').any(|category| category.trim() == name);
                (game, shell) = (is("Game"), is("TerminalEmulator") || is("Development"));
            }
            "MimeType" => {
                let kinds = value.split(';').filter_map(|kind| kind.trim().strip_prefix("x-scheme-handler/"));
                links = kinds.map(str::to_ascii_lowercase).collect();
                let files = value.split(';').map(str::trim).filter(|kind| !kind.is_empty() && !kind.starts_with("x-scheme-handler/"));
                opened = files.map(str::to_string).collect();
            }
            "NoDisplay" if value.trim() == "true" => listed = false,
            // GNOME's too: most of those are only made for GTK.
            "OnlyShowIn" if !value.split(';').any(|of| matches!(of.trim(), "Saule" | "GNOME")) => listed = false,
            "Path" => folder = value.trim().to_string(),
            "TryExec" => needs = value.trim().to_string(),
            "Hidden" | "Terminal" if value.trim() == "true" => hidden = true,
            _ => {}
        }
    }
    if hidden || kind.as_deref() != Some("Application") {
        return None;
    }
    Some(App {
        id: id.to_string(),
        name: name?,
        exec: exec?,
        class,
        icon,
        game,
        shell,
        links,
        kinds: opened,
        listed,
        folder,
        needs,
        home: false,
    })
}

/// What starts a game on the more powerful of two graphics chips (a
/// laptop's GeForce or Radeon beside the processor's own, which draws the
/// screen), by `sys`: NVIDIA's own driver's render offload, for OpenGL
/// through GLX and EGL and for Vulkan (its layer then shows the game
/// NVIDIA's chip alone); Mesa's (`DRI_PRIME`) for any other. A game a
/// launcher starts has it too, from the launcher. Nothing with one chip.
/// A program keeps the chip it started on: it is chosen here.
pub fn powerful_chip(sys: &Path) -> Vec<(&'static str, &'static str)> {
    let cards = fs::read_dir(sys.join("class/drm"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("card").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                && entry.path().join("device").exists()
        })
        .count();
    if cards < 2 {
        return Vec::new();
    }
    if sys.join("module/nvidia").is_dir() {
        return vec![
            ("__NV_PRIME_RENDER_OFFLOAD", "1"),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only"),
        ];
    }
    vec![("DRI_PRIME", "1")]
}

/// What starts the Vulkan games a launcher starts on the more powerful
/// chip, its own window staying on the one that draws the screen: a web
/// view on NVIDIA's chip copies every frame across to the other, and a
/// launcher (RecompLauncher) answered clicks seconds late. NVIDIA's layer
/// shows Vulkan its chip alone; Mesa's is told the chip by its maker and
/// model, the one that does not start the screen (`boot_vga` 0). Nothing
/// with one chip.
pub fn vulkan_chip(sys: &Path) -> Vec<(&'static str, String)> {
    let chip = powerful_chip(sys);
    if chip.is_empty() {
        return Vec::new();
    }
    if chip.contains(&("__VK_LAYER_NV_optimus", "NVIDIA_only")) {
        return vec![("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string())];
    }
    let read = |path: PathBuf| fs::read_to_string(path).ok().map(|t| t.trim().trim_start_matches("0x").to_string());
    fs::read_dir(sys.join("class/drm"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path().join("device"))
        .find(|device| read(device.join("boot_vga")).as_deref() == Some("0"))
        .and_then(|device| Some(format!("{}:{}", read(device.join("vendor"))?, read(device.join("device"))?)))
        .map(|chip| vec![("MESA_VK_DEVICE_SELECT", chip)])
        .unwrap_or_default()
}

/// What a program built on a web view names (Tauri's launchers): WebKitGTK.
const WEB_VIEWS: [&[u8]; 2] = [b"libwebkit2gtk-", b"libwebkitgtk-6"];

/// Whether `program` is the system's own (a package's) and draws with the
/// system's SDL 2, which knows Wayland and is to be told of it: left alone
/// it draws for X11 (`main.rs`'s `APP_ENV` says why it is not told for
/// every app).
fn system_sdl(program: &Path) -> bool {
    const SDL: &[u8] = b"libSDL2-2.0.so";
    program.starts_with("/usr") && needed_names(program).is_some_and(|names| names.windows(SDL.len()).any(|w| w == SDL))
}

/// Whether `program` draws its window with a web view: the program itself,
/// or, where it is a script that starts another (an AppImage's `AppRun`),
/// the programs beside it in `usr/bin` and its `AppRun.wrapped`.
fn web_view(program: &Path) -> bool {
    let names = |path: &Path| {
        needed_names(path).is_some_and(|bytes| WEB_VIEWS.iter().any(|name| bytes.windows(name.len()).any(|w| w == *name)))
    };
    if needed_names(program).is_some() {
        return names(program);
    }
    let Some(folder) = program.parent() else {
        return false;
    };
    let beside = fs::read_dir(folder.join("usr/bin")).into_iter().flatten().flatten().map(|e| e.path());
    std::iter::once(folder.join("AppRun.wrapped"))
        .chain(beside)
        .any(|path| path.is_file() && names(&path))
}

/// The strings a 64-bit program's libraries are named by (the table its
/// `.dynamic` section links to), read alone: a game's program can be
/// hundreds of megabytes, and the bridge waits while it is read.
fn needed_names(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(path).ok()?;
    let mut at = |offset: u64, length: usize| -> Option<Vec<u8>> {
        let mut out = vec![0; length];
        file.seek(SeekFrom::Start(offset)).ok()?;
        file.read_exact(&mut out).ok()?;
        Some(out)
    };
    let head = at(0, 64)?;
    if !head.starts_with(b"\x7fELF") || head[4] != 2 {
        return None;
    }
    let u64_at = |b: &[u8], i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes(b[i..i + 2].try_into().unwrap()) as usize;
    let (offset, size, count) = (u64_at(&head, 0x28), u16_at(&head, 0x3a), u16_at(&head, 0x3c));
    if size < 64 || count == 0 || count > 4096 {
        return None;
    }
    let sections = at(offset, size * count)?;
    let section = |i: usize| sections.get(i * size..i * size + 64);
    // SHT_DYNAMIC, whose link is its string table.
    let dynamic = (0..count).filter_map(section).find(|s| u32_at(s, 4) == 6)?;
    let strings = section(u32_at(dynamic, 0x28) as usize)?;
    let length = u64_at(strings, 0x20).min(16 << 20) as usize;
    at(u64_at(strings, 0x18), length)
}

/// What a program that can open a window here is built with: Wayland
/// itself, or a toolkit that speaks it.
const WAYLAND_SPEAKERS: [&[u8]; 7] = [
    b"libwayland-client.so",
    b"libgtk-3.so",
    b"libgtk-4.so",
    b"libQt5Gui.so",
    b"libQt6Gui.so",
    b"libSDL2-2.0.so",
    b"libSDL3.so",
];

/// Whether the program an `Exec` line runs can open a window here: an X11
/// program alone (ImageMagick's `display`) cannot, and is not offered. A
/// program is read for the libraries it names; one that is not a program
/// (a script that starts another) is given the benefit of the doubt.
pub fn draws_here(exec: &str) -> bool {
    let Some(program) = words(exec, None).into_iter().next() else {
        return false;
    };
    let Some(path) = found(&program) else {
        return false;
    };
    // Every program opens its windows here where Xwayland is installed:
    // an X11 one through it (`x11.rs`).
    if crate::x11_server::installed() {
        return path.is_file();
    }
    let Ok(bytes) = fs::read(&path) else {
        return false;
    };
    if !bytes.starts_with(b"\x7fELF") {
        return true;
    }
    WAYLAND_SPEAKERS
        .iter()
        .any(|name| bytes.windows(name.len()).any(|w| w == *name))
}

/// Where `program` is: itself with a slash in it, or in the PATH, or in
/// /usr/games, where Debian puts its games (Mines is /usr/games/gnome-mines
/// and its entry says only `gnome-mines`) and which a session's PATH need
/// not have.
pub(crate) fn found(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/games", "/usr/local/games"].map(PathBuf::from))
        .map(|d| d.join(program))
        .find(|f| f.is_file())
}

/// The command an `Exec` line runs, as words: `link` where it takes what
/// it is to open (`%U`), and its other field codes left out.
pub(crate) fn words(exec: &str, link: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    let mut started = false;
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            ' ' if !quoted => {
                if started {
                    out.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '%' => match chars.next() {
                Some('%') => {
                    word.push('%');
                    started = true;
                }
                Some('u' | 'U') => {
                    if let Some(link) = link {
                        word.push_str(&address(link));
                        started = true;
                    }
                }
                // An app that takes files and knows no links.
                Some('f' | 'F') => {
                    if let Some(link) = link {
                        word.push_str(&file_of(link).unwrap_or_else(|| link.to_string()));
                        started = true;
                    }
                }
                _ => {}
            },
            _ => {
                word.push(ch);
                started = true;
            }
        }
    }
    if started {
        out.push(word);
    }
    out
}

/// `link` as it is, or the `file://` address of a path: some take a path
/// too, but Flatpak lets an app see only the files it is given so.
fn address(link: &str) -> String {
    if !link.starts_with('/') {
        return link.to_string();
    }
    let mut out = String::from("file://");
    for b in link.bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The path a `file://` link is of, its `%20`s read.
fn file_of(link: &str) -> Option<String> {
    let path = link.strip_prefix("file://")?;
    // A host, which is this computer or left out.
    let path = path.strip_prefix("localhost").unwrap_or(path);
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digits = [bytes.next()?, bytes.next()?];
        out.push(u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?);
    }
    String::from_utf8(out).ok().filter(|path| path.starts_with('/'))
}

/// Whether there is an app `id` to open, or to open a link with.
pub fn opens(id: &str, link: Option<&str>) -> bool {
    entries().iter().any(|app| app.id == id && (app.listed || link.is_some()) && draws_here(&app.exec))
}

/// Open the app `id`, with `link` where it is to open one: false when
/// there is none, or it could not start.
pub fn open(id: &str, link: Option<&str>) -> bool {
    if !opens(id, link) {
        return false;
    }
    let Some(app) = entries().into_iter().find(|app| app.id == id) else {
        return false;
    };
    let words = words(&app.exec, link);
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let Some(program) = found(program) else {
        return false;
    };
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let folder = Some(PathBuf::from(&app.folder)).filter(|folder| folder.is_absolute() && folder.is_dir());
    // A game, and a launcher of games, on the more powerful chip; a
    // launcher drawn by a web view only for the Vulkan games it starts.
    let chip = match (app.game, app.game && web_view(&program)) {
        (true, true) => vulkan_chip(Path::new("/sys")),
        (true, false) => powerful_chip(Path::new("/sys")).into_iter().map(|(k, v)| (k, v.to_string())).collect(),
        _ => Vec::new(),
    };
    // What it may play through, installed since perhaps.
    crate::pulse::listen();
    let runs = program.canonicalize().unwrap_or_else(|_| program.clone());
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(chip)
        .envs(told(&app))
        .envs(crate::formats::of(&words, app.shell))
        // Where an X11 app opens its windows (Dolphin's Flatpak, Wine).
        .envs(crate::x11_server::display().map(|display| ("DISPLAY", display)))
        .envs(system_sdl(&runs).then_some(("SDL_VIDEODRIVER", "wayland,x11")))
        .current_dir(folder.unwrap_or(home))
        .stdin(Stdio::null());
    let known = crate::apart::app(known_as(&app, &entries()), app.home);
    match crate::apart::start(&mut command, &known) {
        Ok(_) => true,
        Err(error) => {
            eprintln!("saule-wayland: {id} did not start: {error}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_says_which_app_it_was_opened_as() {
        assert_eq!(opened_in(b"PATH=/bin\0SAULE_APP=tlauncher\0HOME=/x\0").as_deref(), Some("tlauncher"));
        let app = parse("tlauncher", "[Desktop Entry]\nType=Application\nName=T\nExec=t\n").unwrap();
        let environ: String = told(&app).iter().map(|(name, value)| format!("{name}={value}\0")).collect();
        assert_eq!(opened_in(environ.as_bytes()).as_deref(), Some("tlauncher"));
        assert!(environ.contains("TERM=dumb\0"), "it has no terminal");
        assert_eq!(opened_in(b"SAULE_APPS=1\0XSAULE_APP=2\0"), None);
    }

    #[test]
    fn an_app_with_a_second_entry_is_one_app() {
        let of = |id: &str, rest: &str| parse(id, &format!("[Desktop Entry]\nType=Application\nName=X\n{rest}")).unwrap();
        let all = [
            of("google-chrome", "Exec=/opt/chrome %U\nIcon=chrome\n"),
            of("com.google.Chrome", "Exec=/opt/chrome %U\nIcon=chrome\nNoDisplay=true\n"),
            of("links", "Exec=/opt/chrome --link %U\nIcon=chrome\nNoDisplay=true\n"),
            of("one", "Exec=/usr/bin/flatpak run one\nIcon=one\n"),
            of("two", "Exec=/usr/bin/flatpak run two\nIcon=two\nNoDisplay=true\n"),
            of("bare", "Exec=/opt/chrome\nNoDisplay=true\n"),
        ];
        let known: Vec<&str> = all.iter().map(|app| known_as(app, &all)).collect();
        assert_eq!(known, ["google-chrome", "google-chrome", "google-chrome", "one", "two", "bare"]);
        let written = App { home: true, ..of("mine", "Exec=/opt/chrome\nIcon=chrome\nNoDisplay=true\n") };
        assert_eq!(known_as(&written, &all), "mine");
    }

    #[test]
    fn the_apps_are_looked_at_when_one_comes_or_goes() {
        let home = std::env::temp_dir().join(format!("saule-watched-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let folders = [home.join("share/applications")];
        let mut watch = Watch { fd: None, due: None };
        watch.over(&folders);
        let mut told = || {
            // Heard, and due a moment after, once.
            let first = watch.due_in(&folders);
            std::thread::sleep(SETTLED + Duration::from_millis(100));
            !first && watch.due_in(&folders)
        };
        assert!(!told());
        fs::create_dir_all(&folders[0]).unwrap();
        assert!(told());
        assert!(!told());
        let entry = folders[0].join("app.desktop");
        for text in ["one", "two"] {
            fs::write(&entry, text).unwrap();
            assert!(told());
        }
        fs::remove_file(&entry).unwrap();
        assert!(told());
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn a_program_of_one_app_alone_is_that_app() {
        let app = |id: &str, exec: &str| parse(id, &format!("[Desktop Entry]\nType=Application\nName={id}\nExec={exec}\n")).unwrap();
        let all = || vec![app("code", "/bin/sh %F"), app("one", "/bin/ls one"), app("two", "/bin/ls two")];
        let of = |path: &str| run_by(&Path::new(path).canonicalize().unwrap(), all()).map(|app| app.id);
        assert_eq!(of("/bin/sh").as_deref(), Some("code"));
        assert_eq!(of("/bin/ls"), None);
    }

    /// An AppImage's or an updater's entry, written again in place.
    #[test]
    fn an_entry_written_again_is_noticed() {
        let folder = std::env::temp_dir().join(format!("saule-entries-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        assert_eq!(folder_changed(&folder), None);
        fs::create_dir_all(&folder).unwrap();
        let entry = folder.join("app.desktop");
        fs::write(&entry, "[Desktop Entry]\nName=One\n").unwrap();
        let before = folder_changed(&folder);
        let own = fs::metadata(&folder).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&entry, "[Desktop Entry]\nName=Two\n").unwrap();
        assert_eq!(fs::metadata(&folder).unwrap().modified().unwrap(), own, "the folder says nothing");
        assert!(folder_changed(&folder) > before);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_program_that_comes_has_the_apps_looked_at_again() {
        let bin = std::env::temp_dir().join(format!("saule-programs-{}", std::process::id()));
        fs::create_dir_all(&bin).unwrap();
        let before = changed_of(&[], &bin);
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(bin.join("wine"), "").unwrap();
        assert_ne!(changed_of(&[], &bin), before);
        assert!(watched().contains(&PathBuf::from(PROGRAMS)));
        let _ = fs::remove_dir_all(&bin);
    }

    #[test]
    fn a_file_is_given_as_the_app_takes_it() {
        let file = "/home/a/My film \u{173}.mp4";
        assert_eq!(words("vlc %U", Some(file)), ["vlc", "file:///home/a/My%20film%20%C5%B3.mp4"]);
        assert_eq!(words("wine %f", Some(file)), ["wine", file]);
        assert_eq!(words("claude %U", Some("claude://a%20b")), ["claude", "claude://a%20b"]);
        assert_eq!(file_of(&address(file)).as_deref(), Some(file));
    }

    #[test]
    fn an_app_flatpak_installed_by_itself_is_found_and_the_person_s_own_entry_wins() {
        let folders = folders_of(Some(Path::new("/home/a")));
        let at = |folder: &str| folders.iter().position(|f| f == Path::new(folder)).unwrap();
        assert!(at("/var/lib/flatpak/exports/share/applications") < at("/usr/share/applications"));
        at("/home/a/.local/share/flatpak/exports/share/applications");
        assert_eq!(folders.last().unwrap(), Path::new("/home/a/.local/share/applications"));
    }

    /// A program that names `library` as one it needs: no more of an ELF
    /// file than `needed_names` reads.
    fn program_needing(library: &str) -> Vec<u8> {
        let names = [b"\0", library.as_bytes(), b"\0"].concat();
        let mut file = vec![0; 64 + 128];
        file[..5].copy_from_slice(b"\x7fELF\x02");
        file[0x28..0x30].copy_from_slice(&64u64.to_le_bytes());
        file[0x3a..0x3c].copy_from_slice(&64u16.to_le_bytes());
        file[0x3c..0x3e].copy_from_slice(&2u16.to_le_bytes());
        // The dynamic section, and its names in the second.
        file[64 + 4..64 + 8].copy_from_slice(&6u32.to_le_bytes());
        file[64 + 0x28..64 + 0x2c].copy_from_slice(&1u32.to_le_bytes());
        file[128 + 0x18..128 + 0x20].copy_from_slice(&192u64.to_le_bytes());
        file[128 + 0x20..128 + 0x28].copy_from_slice(&(names.len() as u64).to_le_bytes());
        file.extend(names);
        file
    }

    #[test]
    fn a_game_with_an_sdl_of_its_own_is_not_told_of_wayland() {
        let folder = std::env::temp_dir().join(format!("saule-sdl-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let game = folder.join("game");
        fs::write(&game, program_needing("libSDL2-2.0.so.0")).unwrap();
        assert!(needed_names(&game).is_some_and(|names| names.starts_with(b"\0libSDL2-2.0.so.0")));
        assert!(!system_sdl(&game), "it is not the system's: its SDL may be any");
        // Nor is every app.
        let main = include_str!("main.rs");
        assert!(!main.contains("(\"SDL_VIDEODRIVER\""), "SDL before 2.0.22 takes one name and ends without that driver");
        // Qt and GTK may draw for X11 where they have no Wayland.
        assert!(main.contains("(\"QT_QPA_PLATFORM\", \"wayland;xcb\")") && main.contains("(\"GDK_BACKEND\", \"wayland,x11\")"));
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn an_entry_says_where_its_app_runs_and_whose_it_is() {
        let entry = |more: &str| parse("x", &format!("[Desktop Entry]\nType=Application\nName=X\nExec=x\n{more}\n")).unwrap();
        assert_eq!(entry("Path=/opt/game").folder, "/opt/game");
        assert!(entry("").listed && entry("OnlyShowIn=GNOME;Unity;").listed);
        assert!(!entry("OnlyShowIn=KDE;").listed);
    }

    #[test]
    fn a_game_or_a_launcher_of_games_is_known_by_its_entry() {
        let entry = |categories: &str| {
            format!("[Desktop Entry]\nType=Application\nName=X\nExec=x\nCategories={categories}\n")
        };
        assert!(parse("recomp", &entry("Game;")).unwrap().game);
        assert!(!parse("recomp", &entry("Game;")).unwrap().shell);
        assert!(parse("console", &entry("GTK;System;TerminalEmulator;")).unwrap().shell);
        assert!(parse("dolphin", &entry("Game;Emulator;")).unwrap().game);
        assert!(!parse("gimp", &entry("Graphics;2DGraphics;")).unwrap().game);
        assert!(!parse("x", &entry("GameTools;")).unwrap().game);
        assert!(!parse("x", "[Desktop Entry]\nType=Application\nName=X\nExec=x\n").unwrap().game);
    }

    #[test]
    fn a_game_starts_on_the_more_powerful_of_two_chips() {
        let sys = std::env::temp_dir().join(format!("saule-chips-{}", std::process::id()));
        let _ = fs::remove_dir_all(&sys);
        let card = |name: &str| fs::create_dir_all(sys.join("class/drm").join(name).join("device")).unwrap();
        card("card1");
        card("card1-eDP-1");
        fs::create_dir_all(sys.join("class/drm/renderD128")).unwrap();
        assert!(powerful_chip(&sys).is_empty(), "one chip");
        // Intel's and a GeForce on the open driver.
        card("card0");
        assert_eq!(powerful_chip(&sys), vec![("DRI_PRIME", "1")]);
        // On NVIDIA's own.
        fs::create_dir_all(sys.join("module/nvidia")).unwrap();
        let chip = powerful_chip(&sys);
        assert!(chip.contains(&("__NV_PRIME_RENDER_OFFLOAD", "1")));
        assert!(chip.contains(&("__GLX_VENDOR_LIBRARY_NAME", "nvidia")));
        assert!(chip.contains(&("__VK_LAYER_NV_optimus", "NVIDIA_only")));
        let _ = fs::remove_dir_all(&sys);
    }

    #[test]
    fn a_launcher_drawn_by_a_web_view_gives_the_powerful_chip_to_vulkan_alone() {
        let sys = std::env::temp_dir().join(format!("saule-vulkan-chips-{}", std::process::id()));
        let _ = fs::remove_dir_all(&sys);
        let card = |name: &str, boot: &str, vendor: &str, device: &str| {
            let at = sys.join("class/drm").join(name).join("device");
            fs::create_dir_all(&at).unwrap();
            fs::write(at.join("boot_vga"), format!("{boot}\n")).unwrap();
            fs::write(at.join("vendor"), format!("0x{vendor}\n")).unwrap();
            fs::write(at.join("device"), format!("0x{device}\n")).unwrap();
        };
        card("card0", "1", "8086", "191b");
        assert!(vulkan_chip(&sys).is_empty(), "one chip");
        card("card1", "0", "1002", "6900");
        assert_eq!(vulkan_chip(&sys), vec![("MESA_VK_DEVICE_SELECT", "1002:6900".to_string())]);
        fs::create_dir_all(sys.join("module/nvidia")).unwrap();
        assert_eq!(vulkan_chip(&sys), vec![("__VK_LAYER_NV_optimus", "NVIDIA_only".to_string())]);
        let _ = fs::remove_dir_all(&sys);
    }

    /// A 64-bit program as far as its libraries' names: a header, the
    /// names, and three sections (none, `.dynamic`, the names), the
    /// names put first and the sections last, as a linker puts them.
    fn program_naming(library: &str) -> Vec<u8> {
        let names = format!("\0{library}\0");
        let mut out = vec![0u8; 64];
        out[..5].copy_from_slice(b"\x7fELF\x02");
        out.extend_from_slice(names.as_bytes());
        out.resize(4096, 0);
        let sections = out.len() as u64;
        out[0x28..0x30].copy_from_slice(&sections.to_le_bytes());
        out[0x3a..0x3c].copy_from_slice(&64u16.to_le_bytes());
        out[0x3c..0x3e].copy_from_slice(&3u16.to_le_bytes());
        let mut section = |kind: u32, link: u32, offset: u64, size: u64| {
            let mut s = vec![0u8; 64];
            s[4..8].copy_from_slice(&kind.to_le_bytes());
            s[0x18..0x20].copy_from_slice(&offset.to_le_bytes());
            s[0x20..0x28].copy_from_slice(&size.to_le_bytes());
            s[0x28..0x2c].copy_from_slice(&link.to_le_bytes());
            out.extend_from_slice(&s);
        };
        section(0, 0, 0, 0);
        section(6, 2, 0, 0);
        section(3, 0, 64, names.len() as u64);
        out
    }

    #[test]
    fn a_web_view_is_known_in_a_program_or_beside_an_appimage_s_script() {
        let dir = std::env::temp_dir().join(format!("saule-web-view-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("usr/bin")).unwrap();
        fs::write(dir.join("AppRun"), "#!/bin/sh\nexec \"$(dirname \"$0\")\"/AppRun.wrapped\n").unwrap();
        fs::write(dir.join("usr/bin/game"), program_naming("libSDL2-2.0.so.0")).unwrap();
        assert!(!web_view(&dir.join("AppRun")), "a game's own program");
        // The name read from the table, not anywhere in the program.
        let mut text = program_naming("libSDL2-2.0.so.0");
        text.extend_from_slice(b"libwebkit2gtk-4.1.so.0");
        fs::write(dir.join("usr/bin/game"), text).unwrap();
        assert!(!web_view(&dir.join("usr/bin/game")));
        fs::write(dir.join("usr/bin/launcher"), program_naming("libwebkit2gtk-4.1.so.0")).unwrap();
        assert!(web_view(&dir.join("AppRun")));
        assert!(web_view(&dir.join("usr/bin/launcher")));
        // A program of its own is read alone, not what is beside it.
        fs::write(dir.join("AppRun.wrapped"), program_naming("libSDL2-2.0.so.0")).unwrap();
        assert!(!web_view(&dir.join("AppRun.wrapped")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flatpak_is_known_by_its_sandbox() {
        let info = "[Application]\nname=org.srb2.SRB2\nruntime=runtime/org.freedesktop.Platform/x86_64/24.08\n\n[Instance]\ninstance-id=1\nname=other\n";
        assert_eq!(flatpak_id(info).as_deref(), Some("org.srb2.SRB2"));
        // Only the app's own section names it.
        assert_eq!(flatpak_id("[Instance]\nname=org.srb2.SRB2\n"), None);
        assert_eq!(flatpak_id("[Application]\nname=../x y\n"), None);
        assert_eq!(flatpak_id(""), None);
        // A process that is not in a sandbox.
        assert_eq!(flatpak_of(std::process::id() as i32), None);
    }

    #[test]
    fn an_app_with_a_window_is_read_and_others_are_not() {
        let web = "[Desktop Entry]\nName=Web\nExec=epiphany %U\nType=Application\n\n[Desktop Action new]\nName=New Window\n";
        let app = parse("org.gnome.Epiphany", web).unwrap();
        assert_eq!((app.name.as_str(), app.exec.as_str()), ("Web", "epiphany %U"));
        assert!(parse("x", "[Desktop Entry]\nName=Top\nExec=htop\nType=Application\nTerminal=true\n").is_none());
        assert!(!parse("x", "[Desktop Entry]\nName=Hidden\nExec=x\nType=Application\nNoDisplay=true\n").unwrap().listed);
        assert!(parse("x", "[Desktop Entry]\nName=Gone\nExec=x\nType=Application\nHidden=true\n").is_none());
    }

    #[test]
    fn a_program_that_names_no_wayland_library_does_not_draw_here() {
        let dir = std::env::temp_dir().join(format!("saule-apps-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (x11, gtk, script) = (dir.join("x11"), dir.join("gtk"), dir.join("script"));
        fs::write(&x11, b"\x7fELF....libX11.so.6....").unwrap();
        fs::write(&gtk, b"\x7fELF....libgtk-4.so.1....").unwrap();
        fs::write(&script, b"#!/bin/sh\nexec something\n").unwrap();
        assert!(!draws_here(&x11.to_string_lossy()));
        assert!(draws_here(&format!("{} %U", gtk.display())));
        assert!(draws_here(&script.to_string_lossy()));
        assert!(!draws_here("/nowhere/at/all"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn field_codes_are_left_out_and_quotes_kept_together() {
        assert_eq!(words("epiphany %U", None), ["epiphany"]);
        assert_eq!(words("\"/opt/my app/run\" --new-window %u", None), ["/opt/my app/run", "--new-window"]);
        assert_eq!(words("printf 100%%", None), ["printf", "100%"]);
    }

    #[test]
    fn a_link_goes_where_the_entry_takes_one_in_one_piece() {
        let file = "file:///home/a/My%20caf%C3%A9.txt";
        assert_eq!(words("gimp %F", Some(file)), ["gimp", "/home/a/My café.txt"]);
        assert_eq!(words("code %U", Some(file)), ["code", file]);
        let link = "claude://login?code=a b&c=\"%U\"";
        assert_eq!(words("claude-desktop %U", Some(link)), ["claude-desktop", link]);
        assert_eq!(words("code --open-url %u --uri=%u", Some(link)), ["code", "--open-url", link, &format!("--uri={link}")]);
        assert_eq!(words("x %i %c", Some(link)), ["x"]);
    }
}

/// What an app that has no entry is called, from what its window says it is:
/// the last part of a name such as `com.mojang.minecraft`, which a game
/// opened by its launcher gives; anything else as it is.
pub fn name_from(said: &str) -> String {
    let parts: Vec<&str> = said.split('.').collect();
    let part = |p: &&str| {
        p.starts_with(|c: char| c.is_ascii_alphabetic())
            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    if parts.len() < 3 || !parts.iter().all(part) {
        return said.to_string();
    }
    let last = parts[parts.len() - 1];
    last[..1].to_uppercase() + &last[1..]
}

#[cfg(test)]
mod name_tests {
    use super::name_from;

    #[test]
    fn an_app_without_an_entry_is_called_by_the_end_of_its_identifier() {
        assert_eq!(name_from("com.mojang.minecraft"), "Minecraft");
        assert_eq!(name_from("Minecraft* 1.20.1"), "Minecraft* 1.20.1");
        assert_eq!(name_from("game.x86_64"), "game.x86_64");
        assert_eq!(name_from("Launcher"), "Launcher");
        assert_eq!(name_from(""), "");
    }
}

//! The Linux apps there are to open: those a package installed a desktop
//! entry for (`/usr/share/applications/NAME.desktop`, and the person's
//! own in `~/.local/share/applications`), that are apps with windows of
//! their own (not hidden, not run in a terminal). Opened as their entry
//! says, from here, so that they find this bridge.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

fn folders() -> Vec<PathBuf> {
    let mut out = vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        out.push(Path::new(&home).join(".local/share/applications"));
    }
    out
}

/// Where the apps there are are said for the window manager, which cannot
/// reach this bridge's service (it is another account) and lists them in
/// its search (Spotlight) and Dock: a line each, the entry's name, the
/// app's and its icon rendered as a PNG (`icons.rs`; empty where it has
/// none), tabs between. In /tmp, which every account can read, as the
/// window manager's look is for the apps.
pub const LIST: &str = "/tmp/saule-linux-apps";

/// When the folders the apps are in last changed, as last looked.
fn changed_at() -> Vec<Option<std::time::SystemTime>> {
    folders()
        .iter()
        .map(|f| fs::metadata(f).and_then(|m| m.modified()).ok())
        .collect()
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
            format!("{}\t{}\t{}\n", app.id, app.name, icon)
        })
        .collect();
    let part = format!("{LIST}.{}", std::process::id());
    if fs::write(&part, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
        let _ = fs::rename(&part, LIST);
    }
}

/// Every app there is, by name, a later folder's entry over an earlier's:
/// those that can open a window here.
pub fn installed() -> Vec<App> {
    installed_all().into_iter().filter(|app| draws_here(&app.exec)).collect()
}

fn installed_all() -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    for folder in folders() {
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
            if let Some(app) = parse(&id, &text) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

/// The app a desktop entry describes, if it is one with a window.
fn parse(id: &str, text: &str) -> Option<App> {
    let mut in_entry = false;
    let mut name = None;
    let mut exec = None;
    let mut kind = None;
    let mut class = String::new();
    let mut icon = String::new();
    let mut game = false;
    let mut hidden = false;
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
            "Categories" => game = value.split(';').any(|category| category.trim() == "Game"),
            "NoDisplay" | "Hidden" | "Terminal" if value.trim() == "true" => hidden = true,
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
fn draws_here(exec: &str) -> bool {
    let Some(program) = words(exec).into_iter().next() else {
        return false;
    };
    let Some(path) = found(&program) else {
        return false;
    };
    // Every program opens its windows here where Xwayland is installed:
    // an X11 one through it (`x11.rs`).
    if crate::x11::installed() {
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

/// The command an `Exec` line runs, as words: its field codes (`%U`, the
/// files it is to open) left out, as nothing is given it to open.
fn words(exec: &str) -> Vec<String> {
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

/// Open the app `id`: false when there is none, or it could not start.
pub fn open(id: &str) -> bool {
    let Some(app) = installed().into_iter().find(|app| app.id == id) else {
        return false;
    };
    let words = words(&app.exec);
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let Some(program) = found(program) else {
        return false;
    };
    let home = std::env::var_os("HOME").unwrap_or_default();
    // A game, and a launcher of games, on the more powerful chip.
    let chip = if app.game { powerful_chip(Path::new("/sys")) } else { Vec::new() };
    let start = move |program: PathBuf, args: Vec<String>| {
        Command::new(program)
            .args(args)
            .envs(chip)
            // Where an X11 app opens its windows (Dolphin's Flatpak, Wine).
            .envs(crate::x11::display().map(|display| ("DISPLAY", display)))
            .current_dir(home)
            .stdin(Stdio::null())
            .spawn()
            .is_ok()
    };
    // A Flathub app's sound goes through a server started for it first,
    // waited for away from the windows this bridge keeps drawing.
    if crate::pulse::is_flatpak(&program, args) {
        let args = args.to_vec();
        return std::thread::Builder::new()
            .name("flatpak-open".into())
            .spawn(move || {
                crate::pulse::ready();
                start(program, args);
            })
            .is_ok();
    }
    start(program, args.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_or_a_launcher_of_games_is_known_by_its_entry() {
        let entry = |categories: &str| {
            format!("[Desktop Entry]\nType=Application\nName=X\nExec=x\nCategories={categories}\n")
        };
        assert!(parse("recomp", &entry("Game;")).unwrap().game);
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
        assert!(parse("x", "[Desktop Entry]\nName=Hidden\nExec=x\nType=Application\nNoDisplay=true\n").is_none());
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
        assert_eq!(words("epiphany %U"), ["epiphany"]);
        assert_eq!(words("\"/opt/my app/run\" --new-window %u"), ["/opt/my app/run", "--new-window"]);
        assert_eq!(words("printf 100%%"), ["printf", "100%"]);
    }
}

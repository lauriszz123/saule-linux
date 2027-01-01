//! What apps draw with and read controllers through, for the report: the
//! graphics driver each program loaded (a game on `libvulkan_lvp`, the
//! processor's, is slow), the Flatpak add-ons that give its apps their
//! drivers (NVIDIA's own, `GL.nvidia-…`), who may open each
//! controller's device files, and what Linux apps wrote in their own logs
//! lately: a game a launcher starts through Proton prints nowhere the
//! session sees, and one that quit at once left no other trace.

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use super::text::*;

/// Whether `name`, a library mapped, is a graphics driver: Vulkan's
/// (`libvulkan_intel`, `libvulkan_lvp`, `libnvidia-glvkspirv`), Mesa's,
/// NVIDIA's own, or the vendor glvnd chose (`libGLX_nvidia`).
fn driver(name: &str) -> bool {
    (name.starts_with("libvulkan_") && name != "libvulkan.so.1")
        || name.ends_with("_dri.so")
        || name.starts_with("libgallium")
        || name.starts_with("libnvidia-glcore")
        || name.starts_with("libnvidia-eglcore")
        || name.starts_with("libnvidia-glvkspirv")
        || name.starts_with("libGLX_")
        || name.starts_with("libEGL_")
}

/// Each program (WebKit's aside, which have their own section) with the
/// graphics drivers it has loaded, and for a Flatpak app's, the add-on
/// they came from (`GL/nvidia-580-196-11`).
pub(super) fn drawing_loaded(proc: &Path) -> String {
    let mut text = String::new();
    let mut pids: Vec<u32> = fs::read_dir(proc)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_string_lossy().parse::<u32>().ok())
        .collect();
    pids.sort_unstable();
    for pid in pids {
        let folder = proc.join(pid.to_string());
        let command = read(&folder.join("cmdline").to_string_lossy()).replace('\0', " ");
        let command = command.trim();
        if command.is_empty() || command.contains("wpe-webkit-2.0/WPE") {
            continue;
        }
        let maps = read(&folder.join("maps").to_string_lossy());
        let mut names: Vec<String> = maps
            .lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .filter_map(|path| {
                let name = path.rsplit('/').next()?;
                if !driver(name) {
                    return None;
                }
                // `/usr/lib/x86_64-linux-gnu/GL/default/lib/…` in a sandbox.
                let from = path.split("/GL/").nth(1).and_then(|rest| rest.split('/').next());
                Some(match from {
                    Some(add_on) => format!("{name} (GL/{add_on})"),
                    None => name.to_string(),
                })
            })
            .collect();
        names.sort();
        names.dedup();
        if names.is_empty() {
            continue;
        }
        let short: String = command.chars().take(100).collect();
        let _ = writeln!(text, "{pid:>5} {short}");
        let _ = writeln!(text, "      {}", names.join(" "));
    }
    if text.is_empty() {
        text.push_str("no program has a graphics driver loaded\n");
    }
    text
}

/// The graphics add-ons Flatpak has installed in `dir`
/// (`org.freedesktop.Platform.GL.default`, `….GL.nvidia-580-196-11`).
pub(super) fn flatpak_gl(dir: &Path) -> String {
    let mut found: Vec<String> = fs::read_dir(dir.join("runtime"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("org.freedesktop.Platform.GL"))
        .collect();
    found.sort();
    if found.is_empty() {
        return "Flatpak's graphics add-ons: none\n".into();
    }
    format!("Flatpak's graphics add-ons: {}\n", found.join(" "))
}

/// Each controller's device files in `dev` (`input/event*`, `input/js*`,
/// `hidraw*`), with their owner's group and mode, by the names `sys`
/// gives the devices; and `groups` (`/etc/group`) for the names.
pub(super) fn controller_files(dev: &Path, sys: &Path, groups: &str) -> String {
    let name_of_group = |gid: u32| {
        groups
            .lines()
            .find_map(|line| {
                let fields: Vec<&str> = line.split(':').collect();
                (fields.get(2).and_then(|g| g.parse::<u32>().ok()) == Some(gid)).then(|| fields[0].to_string())
            })
            .unwrap_or_else(|| gid.to_string())
    };
    let mut text = String::new();
    let mut nodes: Vec<(String, String)> = Vec::new();
    for (folder, class) in [("input", "input"), ("", "hidraw")] {
        let Ok(entries) = fs::read_dir(dev.join(folder)) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let ours = if class == "input" {
                file.starts_with("event") || file.starts_with("js")
            } else {
                file.starts_with("hidraw")
            };
            if !ours {
                continue;
            }
            let device = sys.join(format!("class/{class}/{file}/device"));
            let name = if class == "input" {
                read(&device.join("name").to_string_lossy())
            } else {
                read(&device.join("uevent").to_string_lossy())
                    .lines()
                    .find_map(|line| line.strip_prefix("HID_NAME=").map(str::to_string))
                    .unwrap_or_default()
            };
            let path = if folder.is_empty() { file.clone() } else { format!("{folder}/{file}") };
            nodes.push((path, name.trim().to_string()));
        }
    }
    nodes.sort();
    for (path, name) in nodes {
        let lower = name.to_lowercase();
        let pad = ["controller", "gamepad", "joystick", "dualsense", "dualshock", "xbox", "pad"];
        if !pad.iter().any(|word| lower.contains(word)) && !path.starts_with("input/js") {
            continue;
        }
        let Ok(meta) = fs::metadata(dev.join(&path)) else { continue };
        let _ = writeln!(
            text,
            "/dev/{path} {} {:o} {name}",
            name_of_group(meta.gid()),
            meta.permissions().mode() & 0o777
        );
    }
    if text.is_empty() {
        text.push_str("no controller's device files\n");
    }
    text
}

/// The most log files shown, newest first, and the lines of each.
const LOGS_MOST: usize = 12;
const LOG_LINES: usize = 60;
/// And how much of a long one is read for them.
const LOG_BYTES: u64 = 4 * 1024 * 1024;
/// How recent a log must be to be shown.
const LOG_WITHIN: std::time::Duration = std::time::Duration::from_secs(3 * 3600);

/// The ends of the log files Linux apps wrote in the last hours, under
/// each home in `homes`: Flatpak apps' own folders (`.var/app/ID/…`,
/// Epic Games' launcher's `logs/`), and Proton's (`steam-ID.log` in the
/// home, written with `PROTON_LOG=1`; the note Epic's umu shim leaves
/// of each launch, in the app's cache folder), and RecompLauncher's: its
/// trail, and what each game it starts writes in the game's folder
/// under `~/Games` or its profile (Longshot's `longshot_log.txt`), a
/// crash's last words among it.
pub(super) fn recent_logs(homes: &Path, now: std::time::SystemTime) -> String {
    let mut found: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let mut whose = std::collections::HashMap::new();
    for home in fs::read_dir(homes).into_iter().flatten().flatten() {
        let home = home.path();
        let Ok(owner) = fs::symlink_metadata(&home).map(|home| home.uid()) else { continue };
        // Any folder on the way may become a link as it is looked in: no
        // further than the home's own account can read. (Its group has its
        // number; the home's is the window manager's, which may pass.)
        let _reach = crate::files::Reach::of(owner, owner);
        whose.insert(home.clone(), owner);
        logs_in(&home, 0, 0, now, &mut found);
        for app in fs::read_dir(home.join(".var/app")).into_iter().flatten().flatten() {
            logs_in(&app.path(), 0, 6, now, &mut found);
        }
        logs_in(&home.join(".local/share/com.recomplauncher.app"), 0, 0, now, &mut found);
        logs_in(&home.join("Games"), 0, 6, now, &mut found);
        // Minecraft's own (latest.log), and what it wrote as it crashed.
        logs_in(&home.join(".minecraft"), 0, 0, now, &mut found);
        logs_in(&home.join(".minecraft/logs"), 0, 0, now, &mut found);
        logs_in(&home.join(".minecraft/crash-reports"), 0, 0, now, &mut found);
        // Longshot (a game RecompLauncher builds) keeps longshot_log.txt in its profile.
        logs_in(&home.join(".config/Longshot"), 0, 3, now, &mut found);
    }
    found.sort_by_key(|f| std::cmp::Reverse(f.0));
    let mut text = String::new();
    for (_, path) in found.into_iter().take(LOGS_MOST) {
        let owner = whose.iter().find(|(home, _)| path.starts_with(home)).map(|(_, owner)| *owner);
        let _reach = owner.map(|owner| crate::files::Reach::of(owner, owner));
        let body = String::from_utf8_lossy(&crate::files::read_end(&path, LOG_BYTES).unwrap_or_default()).into_owned();
        let lines: Vec<&str> = body.lines().collect();
        // A crash report says what went wrong first; a log, last.
        let count = lines.len().min(LOG_LINES);
        let crash = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with("crash-"));
        let (which, shown) = if crash { ("first", &lines[..count]) } else { ("last", &lines[lines.len() - count..]) };
        let _ = writeln!(text, "{} ({which} {count} of {} lines)", path.display(), lines.len());
        for line in shown {
            let line: String = line.chars().take(300).collect();
            let _ = writeln!(text, "  {line}");
        }
    }
    if text.is_empty() {
        text.push_str("no app wrote a log lately\n");
    }
    text
}

fn logs_in(
    folder: &Path,
    depth: usize,
    deepest: usize,
    now: std::time::SystemTime,
    found: &mut Vec<(std::time::SystemTime, std::path::PathBuf)>,
) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() {
            // Not a game's own files, nor Wine's whole C: drive.
            let name = entry.file_name();
            if depth < deepest && name != "pfx" && name != "drive_c" {
                logs_in(&path, depth + 1, deepest, now, found);
            }
        } else if kind.is_file() && is_log(&path) {
            let Ok(changed) = entry.metadata().and_then(|m| m.modified()) else { continue };
            let recent = now.duration_since(changed).map(|age| age <= LOG_WITHIN).unwrap_or(true);
            if recent {
                found.push((changed, path));
            }
        }
    }
}

/// A log by its name: `game.log`, or `longshot_log.txt` and the like, or
/// Minecraft's `crash-2026-12-30_19.58.02-client.txt`.
fn is_log(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    name.ends_with(".log") || name.ends_with("log.txt") || (name.starts_with("crash-") && name.ends_with(".txt"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_program_s_graphics_driver_is_named_with_its_add_on() {
        let proc = std::env::temp_dir().join(format!("saule-report-apps-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proc);
        let game = proc.join("400");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("cmdline"), "dolphin-emu\0").unwrap();
        fs::write(
            game.join("maps"),
            "7f00-7f01 r-xp 0 08:01 1 /usr/lib/x86_64-linux-gnu/GL/default/lib/libvulkan_lvp.so\n\
             7f01-7f02 r-xp 0 08:01 2 /usr/lib/x86_64-linux-gnu/libvulkan.so.1\n\
             7f02-7f03 r-xp 0 08:01 3 /usr/lib/x86_64-linux-gnu/libc.so.6\n",
        )
        .unwrap();
        let idle = proc.join("12");
        fs::create_dir_all(&idle).unwrap();
        fs::write(idle.join("cmdline"), "/bin/sh\0").unwrap();
        fs::write(idle.join("maps"), "").unwrap();
        assert_eq!(drawing_loaded(&proc), "  400 dolphin-emu\n      libvulkan_lvp.so (GL/default)\n");
        let _ = fs::remove_dir_all(&proc);
    }

    #[test]
    fn a_controller_s_files_are_said_with_their_group_and_mode() {
        let root = std::env::temp_dir().join(format!("saule-report-pads-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (dev, sys) = (root.join("dev"), root.join("sys"));
        fs::create_dir_all(dev.join("input")).unwrap();
        for (file, mode) in [("input/event20", 0o660), ("input/event3", 0o660), ("hidraw0", 0o600)] {
            fs::write(dev.join(file), "").unwrap();
            fs::set_permissions(dev.join(file), fs::Permissions::from_mode(mode)).unwrap();
        }
        let pad = root.join("devices/pad");
        fs::create_dir_all(&pad).unwrap();
        fs::write(pad.join("name"), "Wireless Controller\n").unwrap();
        fs::write(pad.join("uevent"), "HID_ID=0005:0000054C:00000CE6\nHID_NAME=Wireless Controller\n").unwrap();
        let keys = root.join("devices/keys");
        fs::create_dir_all(&keys).unwrap();
        fs::write(keys.join("name"), "AT Translated Set 2 keyboard\n").unwrap();
        for (class, file, to) in [("input", "event20", &pad), ("input", "event3", &keys), ("hidraw", "hidraw0", &pad)] {
            fs::create_dir_all(sys.join(format!("class/{class}/{file}"))).unwrap();
            symlink(to, sys.join(format!("class/{class}/{file}/device"))).unwrap();
        }
        let gid = fs::metadata(dev.join("hidraw0")).unwrap().gid();
        let groups = format!("people:x:{gid}:\n");
        assert_eq!(
            controller_files(&dev, &sys, &groups),
            "/dev/hidraw0 people 600 Wireless Controller\n/dev/input/event20 people 660 Wireless Controller\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn what_linux_apps_logged_lately_is_shown_and_older_logs_are_not() {
        let base = std::env::temp_dir().join(format!("saule-report-logs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let logs = base.join("lrc/.var/app/com.epicgames.launcher/data/com.epicgames.eglv2/logs");
        fs::create_dir_all(&logs).unwrap();
        let game: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        fs::write(logs.join("game.log"), game).unwrap();
        fs::write(base.join("lrc/steam-818447.log"), "err: wine: could not load kernel32.dll\n").unwrap();
        // Epic's umu shim notes each launch in the app's cache folder.
        let cache = base.join("lrc/.var/app/com.epicgames.launcher/cache/com.epicgames.eglv2");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("umu-shim.log"), "egl-umu-shim: umu-run PROTONPATH=UMU-Latest\n").unwrap();
        let game = base.join("lrc/Games/Recomp Library/longshot/builds/default");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("game.log"), "renderer: device lost\n").unwrap();
        let diagnostics = base.join("lrc/Games/Recomp Library/longshot/builds/default/diagnostics/logs");
        fs::create_dir_all(&diagnostics).unwrap();
        fs::write(diagnostics.join("longshot_log.txt"), "vk: status: 3900 of 4096 MB\n").unwrap();
        let profile = base.join("lrc/.config/Longshot/logs");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("longshot_log.txt"), "boot: started\n").unwrap();
        fs::write(profile.join("notes.txt"), "not a log\n").unwrap();
        let trail = base.join("lrc/.local/share/com.recomplauncher.app");
        fs::create_dir_all(&trail).unwrap();
        fs::write(trail.join("launcher-trail.log"), "Longshot closed unexpectedly\n").unwrap();
        fs::create_dir_all(base.join("lrc/.var/app/x/pfx")).unwrap();
        fs::write(base.join("lrc/.var/app/x/pfx/wine.log"), "inside the prefix\n").unwrap();
        let now = std::time::SystemTime::now();
        let minecraft = base.join("lrc/.minecraft");
        fs::create_dir_all(minecraft.join("logs")).unwrap();
        fs::create_dir_all(minecraft.join("crash-reports")).unwrap();
        fs::write(minecraft.join("logs/latest.log"), "[Render thread/INFO]: Backend library: LWJGL\n").unwrap();
        fs::write(minecraft.join("crash-reports/crash-2026-12-30_19.58.02-client.txt"), "GLFW error 65542\n").unwrap();

        let text = recent_logs(&base, now);
        assert!(text.contains("Backend library: LWJGL"), "{text}");
        assert!(text.contains("GLFW error 65542"), "{text}");
        assert!(text.contains("game.log (last 60 of 100 lines)"), "{text}");
        assert!(text.contains("  line 100\n") && !text.contains("  line 40\n"));
        assert!(text.contains("could not load kernel32.dll"));
        assert!(text.contains("egl-umu-shim: umu-run PROTONPATH=UMU-Latest"));
        assert!(!text.contains("inside the prefix"));
        assert!(text.contains("renderer: device lost") && text.contains("Longshot closed unexpectedly"));
        assert!(text.contains("vk: status: 3900 of 4096 MB") && text.contains("boot: started"));
        assert!(!text.contains("not a log"));
        // A day later, none of them is recent.
        let later = now + std::time::Duration::from_secs(24 * 3600);
        assert_eq!(recent_logs(&base, later), "no app wrote a log lately\n");
        let _ = fs::remove_dir_all(&base);
    }

    /// What only root can read must not come into the report by a link an
    /// app put where its log was.
    #[test]
    fn a_log_that_is_a_link_is_not_read() {
        let base = std::env::temp_dir().join(format!("saule-report-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("ada")).unwrap();
        fs::write(base.join("password"), "pbkdf2").unwrap();
        std::os::unix::fs::symlink(base.join("password"), base.join("ada/a.log")).unwrap();
        fs::write(base.join("ada/b.log"), "its own").unwrap();
        let text = recent_logs(&base, std::time::SystemTime::now());
        assert!(text.contains("its own") && !text.contains("pbkdf2"), "{text}");
        // And as the file is read, should it have become one since.
        assert_eq!(read_theirs(&base.join("ada/a.log")), "");
        fs::remove_dir_all(&base).unwrap();
    }
}

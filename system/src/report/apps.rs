//! What apps draw with and read controllers through, for the report: the
//! graphics driver each program loaded (a game on `libvulkan_lvp`, the
//! processor's, is slow), the Flatpak add-ons that give its apps their
//! drivers (NVIDIA's own, `GL.nvidia-…`), and who may open each
//! controller's device files.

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
}

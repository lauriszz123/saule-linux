//! NVIDIA's own driver, from its graphics files on the disk
//! (`scripts/build-nvidia.sh`): its modules loaded, its device files made,
//! and its EGL and GBM libraries put where drawing finds them. None of it
//! is copied into memory: the libraries are linked to where they are.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::load::{self, Modules};
use crate::disk::GL_DIR;

/// Where the system's libraries are looked for: what libEGL_nvidia needs
/// is found here by name.
const LIBRARIES: &str = "/usr/lib/x86_64-linux-gnu";
/// The character device numbers NVIDIA's driver answers on.
const MAJOR: u32 = 195;
const CONTROL: u32 = 255;
const MODESET: u32 = 254;

/// Load NVIDIA's driver from `folder`, the graphics files' folder. `off`:
/// a laptop's chip that the driver may power off while nothing draws on
/// it. `saved`: where the chip's memory is kept while the machine sleeps.
pub fn start(
    folder: &Path,
    modules: &Modules,
    done: &mut HashSet<String>,
    off: bool,
    saved: &Path,
) -> Result<(), String> {
    super::link_firmware(&folder.join("firmware"));
    let order = fs::read_to_string(folder.join("load"))
        .map_err(|error| format!("{}: {error}", folder.join("load").display()))?;
    for line in order.lines() {
        match line.split_once(' ') {
            Some(("kernel", name)) => modules.load(name, "", done)?,
            Some(("own", name)) => {
                let params = params(name, off, saved);
                load::insert_apart(
                    &folder.join("modules").join(format!("{name}.ko.zst")),
                    &params,
                )
                .map_err(|error| format!("{name}: {error}"))?;
                done.insert(load::module_name(name));
            }
            _ => {}
        }
    }
    nodes();
    libraries(folder);
    Ok(())
}

fn params(module: &str, off: bool, saved: &Path) -> String {
    match module {
        // Its memory kept across sleep (`system/src/power.rs` tells it
        // when), in a file on the data disk rather than in memory.
        "nvidia" => {
            let mut params = format!(
                "NVreg_PreserveVideoMemoryAllocations=1 NVreg_TemporaryFilePath={}",
                saved.display()
            );
            if off {
                params.push_str(" NVreg_DynamicPowerManagement=0x02");
            }
            params
        }
        // A DRM device of its own, which GBM and the display server draw
        // on, and the console on it.
        "nvidia-drm" => "modeset=1 fbdev=1".into(),
        _ => String::new(),
    }
}

/// `/dev/nvidiactl`, `/dev/nvidia-modeset` and one `/dev/nvidiaN` per chip:
/// the driver makes none of its own (`nvidia-modprobe` would). Anyone may
/// open them, as a DRM render node.
fn nodes() {
    let mut wanted = vec![
        ("nvidiactl".to_string(), CONTROL),
        ("nvidia-modeset".to_string(), MODESET),
    ];
    for gpu in fs::read_dir("/proc/driver/nvidia/gpus")
        .into_iter()
        .flatten()
        .flatten()
    {
        let information = fs::read_to_string(gpu.path().join("information")).unwrap_or_default();
        let minor = information.lines().find_map(|line| {
            line.strip_prefix("Device Minor:")
                .and_then(|n| n.trim().parse::<u32>().ok())
        });
        if let Some(minor) = minor {
            wanted.push((format!("nvidia{minor}"), minor));
        }
    }
    for (name, minor) in wanted {
        let path = format!("/dev/{name}");
        let Ok(c_path) = std::ffi::CString::new(path.clone()) else {
            continue;
        };
        let _ = fs::remove_file(&path);
        // SAFETY: a NUL-terminated path and a device number.
        let made = unsafe {
            libc::mknod(
                c_path.as_ptr(),
                libc::S_IFCHR | 0o666,
                libc::makedev(MAJOR, minor),
            )
        };
        if made != 0 {
            crate::log::warn(&format!(
                "graphics: could not make {path}: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: as above; mknod's mode is cut by the umask.
        unsafe { libc::chmod(c_path.as_ptr(), 0o666) };
    }
}

/// Where the Linux apps' own libglvnd and Vulkan loader (Ubuntu's) look
/// for drivers: a game started on this chip (`wayland/src/apps.rs`)
/// finds NVIDIA's EGL, and its Vulkan driver and layer, there.
const APPS_EGL_VENDORS: &str = "/usr/share/glvnd/egl_vendor.d";
const APPS_VULKAN: &str = "/usr/share/vulkan";

/// The libraries linked where they are found by name, GBM's backend
/// where Shine looks for it, libglvnd and libEGL_nvidia told of
/// NVIDIA's EGL and of its drawing on GBM, and the Vulkan loader of its
/// driver.
fn libraries(folder: &Path) {
    let lib = folder.join("lib");
    for entry in fs::read_dir(&lib).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let at = Path::new(LIBRARIES).join(entry.file_name());
        let _ = fs::remove_file(&at);
        let _ = symlink(entry.path(), at);
    }
    let gl = Path::new(GL_DIR);
    let places = [
        (
            lib.join("gbm/nvidia-drm_gbm.so"),
            gl.join("gbm/nvidia-drm_gbm.so"),
        ),
        (
            folder.join("egl/vendor/10_nvidia.json"),
            gl.join("egl_vendor.d/10_nvidia.json"),
        ),
        (
            folder.join("egl/platform/15_nvidia_gbm.json"),
            gl.join("egl_external_platform.d/15_nvidia_gbm.json"),
        ),
        (
            folder.join("egl/vendor/10_nvidia.json"),
            Path::new(APPS_EGL_VENDORS).join("10_nvidia.json"),
        ),
        (
            folder.join("vulkan/icd.d/nvidia_icd.json"),
            Path::new(APPS_VULKAN).join("icd.d/nvidia_icd.json"),
        ),
        (
            folder.join("vulkan/implicit_layer.d/nvidia_layers.json"),
            Path::new(APPS_VULKAN).join("implicit_layer.d/nvidia_layers.json"),
        ),
    ];
    for (from, to) in places {
        // A pack made before it carried Vulkan.
        if !from.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::remove_file(&to);
        let _ = symlink(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_laptops_chip_is_let_power_off() {
        let saved = Path::new("/data/system/var/tmp");
        assert_eq!(
            params("nvidia", true, saved),
            "NVreg_PreserveVideoMemoryAllocations=1 NVreg_TemporaryFilePath=/data/system/var/tmp \
             NVreg_DynamicPowerManagement=0x02"
        );
        assert!(!params("nvidia", false, saved).contains("DynamicPowerManagement"));
        assert_eq!(params("nvidia-drm", false, saved), "modeset=1 fbdev=1");
        assert_eq!(params("nvidia-modeset", false, saved), "");
    }
}

//! Linux apps on the graphics chip, where this computer's can take them;
//! on the processor where it cannot.
//!
//! Decided once, as the bridge starts ([`decide`]):
//!
//! - **On the chip** when the display server draws on one that takes in
//!   other processes' buffers (dma-bufs) and is new enough for what Linux
//!   apps draw with: OpenGL ES 3.0, or OpenGL 3.3 — what GTK 4's and
//!   WebKit's GPU drawing need. Apps are then offered `linux-dmabuf`, with
//!   the chip's render device ([`render_device`]) as the one to draw on,
//!   and a window that is one surface goes to the display server as the
//!   app's own buffers, uncopied. A window with a menu open over it, or
//!   whose buffers the server will not take, is drawn here from them
//!   instead, read by the processor ([`read`]): which is why the buffers
//!   are asked for in the plain layout (`LINEAR`), which a processor can
//!   read.
//! - **On the processor** otherwise (an older chip, as a GMA 3150 with
//!   OpenGL ES 2.0, which cannot run WebKit's shaders; or no chip the
//!   display server draws on): apps are not offered `linux-dmabuf`, and are
//!   told to draw on the processor ([`CPU_ENV`]), else WebKit draws on the
//!   chip anyway and every frame is read back from it.
//!
//! What apps are told is written for init too ([`ENV_FILE`]), which starts
//! the apps the window manager opens.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use smithay::backend::allocator::dmabuf::{Dmabuf, DmabufMappingMode, DmabufSyncFlags};
use smithay::backend::allocator::Buffer;

use crate::compose::Area;

/// What apps are told to draw on the processor.
pub const CPU_ENV: [(&str, &str); 3] = [
    ("GSK_RENDERER", "cairo"),
    ("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1"),
    ("WEBKIT_DMABUF_RENDERER_FORCE_SHM", "1"),
];

/// Where what apps are told about drawing is written, in the person's
/// runtime folder: `NAME=VALUE` lines, none when they draw on the chip.
/// Init reads it for every app it starts while the bridge runs.
pub const ENV_FILE: &str = "saule-wayland.env";

/// Whether the display server's chip is one Linux apps draw on: it takes
/// in buffers, and its OpenGL is `major.minor`, ES or not.
pub fn capable(imports: bool, major: u32, minor: u32, es: bool) -> bool {
    let least = if es { (3, 0) } else { (3, 3) };
    imports && (major, minor) >= least
}

/// The render device (its device number) of the chip whose card has a
/// screen connected: the one the display server draws on.
pub fn render_device() -> Option<(libc::dev_t, PathBuf)> {
    let mut cards: Vec<_> = fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.file_name()).collect();
    cards.sort();
    let connected = cards.iter().find_map(|name| {
        let name = name.to_string_lossy();
        // `card0-LVDS-1`: a connector of `card0`.
        let (card, _) = name.split_once('-')?;
        let status = fs::read_to_string(format!("/sys/class/drm/{name}/status")).ok()?;
        (status.trim() == "connected").then(|| card.to_string())
    });
    let card = connected.unwrap_or_else(|| "card0".into());
    let nodes = fs::read_dir(format!("/sys/class/drm/{card}/device/drm")).ok()?;
    let node = nodes
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| n.starts_with("renderD"))?;
    let path = Path::new("/dev/dri").join(node);
    let rdev = fs::metadata(&path).ok()?.rdev();
    Some((rdev as libc::dev_t, path))
}

/// Write what apps are told for init: `env`, as lines.
pub fn tell_init(env: &[(&str, &str)]) {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    let text: String = env.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    let _ = fs::write(Path::new(&runtime).join(ENV_FILE), text);
}

/// Read `area` of the app's GPU buffer `dmabuf` (`w`×`h`, plain layout)
/// into `data`, row by row; false where it cannot be read.
pub fn read(dmabuf: &Dmabuf, w: usize, h: usize, area: Area, data: &mut [u32]) -> bool {
    let Some(stride) = dmabuf.strides().next() else {
        return false;
    };
    let stride = stride as usize;
    if dmabuf.num_planes() != 1 || data.len() < w * h || stride < w * 4 {
        return false;
    }
    let Ok(map) = dmabuf.map_plane(0, DmabufMappingMode::READ) else {
        return false;
    };
    if map.length() < stride * (h - 1) + w * 4 {
        return false;
    }
    // SAFETY: mapped for `length()` bytes until `map` is dropped, at the
    // end of this function.
    let bytes = unsafe { std::slice::from_raw_parts(map.ptr() as *const u8, map.length()) };
    let _ = dmabuf.sync_plane(0, DmabufSyncFlags::START | DmabufSyncFlags::READ);
    let (x, y, cw, ch) = area.within(Area::of(0, 0, w as i32, h as i32)).rect();
    for row in y..y + ch {
        let line = &bytes[row * stride + x * 4..row * stride + (x + cw) * 4];
        for (d, b) in data[row * w + x..row * w + x + cw].iter_mut().zip(line.chunks_exact(4)) {
            *d = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
    }
    let _ = dmabuf.sync_plane(0, DmabufSyncFlags::END | DmabufSyncFlags::READ);
    true
}

/// The size of the app's GPU buffer.
pub fn size(dmabuf: &Dmabuf) -> (usize, usize) {
    let size = dmabuf.size();
    (size.w.max(0) as usize, size.h.max(0) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chip_is_used_from_opengl_es_3_or_opengl_3_3() {
        assert!(!capable(true, 2, 0, true), "a GMA 3150");
        assert!(capable(true, 3, 0, true));
        assert!(capable(true, 3, 1, true));
        assert!(!capable(true, 3, 0, false));
        assert!(capable(true, 4, 6, false));
        assert!(!capable(false, 3, 2, true), "one that takes no buffers");
    }
}

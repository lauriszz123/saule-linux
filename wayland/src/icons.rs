//! The icon each Linux app ships with, for the window manager to show (in
//! the Dock and Spotlight) beside the apps here, whose icons it draws.
//!
//! An app's desktop entry names its icon (`Icon=`), which is found as the
//! freedesktop icon theme rules have it: in the hicolor theme, where apps
//! put theirs, scalable (SVG) first and then the largest pictures; then in
//! `pixmaps`; or the entry gives a file. The window manager draws PNGs
//! only, and small: each is rendered once to a [`SIZE`]-pixel PNG in
//! [`FOLDER`], which every account can read, and again only when the
//! app's icon is newer than it.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use resvg::tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use resvg::usvg;

/// Where the rendered icons are, a file each: the desktop entry's name and
/// `.png`.
pub const FOLDER: &str = "/tmp/saule-linux-icons";

/// How big a rendered icon is, in pixels: the Dock shows them at about
/// two thirds of this.
const SIZE: u32 = 64;

/// The theme's folders, best first: drawn to be any size, then pictures
/// from the biggest that is not much more than needed.
const SIZES: [&str; 10] = [
    "scalable", "128x128", "256x256", "96x96", "512x512", "64x64", "48x48", "32x32", "24x24", "16x16",
];

/// The rendered icon of the app `id`, whose entry names the icon `name`:
/// rendered now where it is not yet, nil where there is none to be had.
pub fn rendered(id: &str, name: &str) -> Option<PathBuf> {
    let source = find(name)?;
    let out = Path::new(FOLDER).join(format!("{id}.png"));
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(made), Some(changed)) = (modified(&out), modified(&source)) {
        if made >= changed {
            return Some(out);
        }
    }
    let png = render(&source)?.encode_png().ok()?;
    if fs::create_dir_all(FOLDER).is_ok() {
        let _ = fs::set_permissions(FOLDER, fs::Permissions::from_mode(0o755));
    }
    let part = Path::new(FOLDER).join(format!(".{id}.{}", std::process::id()));
    fs::write(&part, png).ok()?;
    let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
    fs::rename(&part, &out).ok()?;
    Some(out)
}

/// The file of the icon called `name`: a path itself, or looked for.
fn find(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let given = Path::new(name);
    if given.is_absolute() {
        return given.is_file().then(|| given.to_path_buf());
    }
    let mut bases = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        bases.push(Path::new(&home).join(".local/share"));
    }
    bases.push(PathBuf::from("/usr/local/share"));
    bases.push(PathBuf::from("/usr/share"));

    for size in SIZES {
        for base in &bases {
            for kind in ["svg", "png"] {
                let file = base.join("icons/hicolor").join(size).join("apps").join(format!("{name}.{kind}"));
                if file.is_file() {
                    return Some(file);
                }
            }
        }
    }
    for base in &bases {
        for kind in ["svg", "png"] {
            let file = base.join("pixmaps").join(format!("{name}.{kind}"));
            if file.is_file() {
                return Some(file);
            }
        }
    }
    None
}

/// The icon at `source`, an SVG or a PNG, in the middle of a square of
/// [`SIZE`], as big as fits.
fn render(source: &Path) -> Option<Pixmap> {
    let mut canvas = Pixmap::new(SIZE, SIZE)?;
    let bytes = fs::read(source).ok()?;
    let side = SIZE as f32;
    let fit = |w: f32, h: f32| {
        let scale = side / w.max(h);
        Transform::from_scale(scale, scale).post_translate((side - w * scale) / 2.0, (side - h * scale) / 2.0)
    };
    if source.extension().is_some_and(|e| e == "svg") {
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).ok()?;
        let size = tree.size();
        resvg::render(&tree, fit(size.width(), size.height()), &mut canvas.as_mut());
    } else {
        let picture = Pixmap::decode_png(&bytes).ok()?;
        let paint = PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        };
        let at = fit(picture.width() as f32, picture.height() as f32);
        canvas.draw_pixmap(0, 0, picture.as_ref(), &paint, at, None);
    }
    Some(canvas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_svg_fills_the_square() {
        let dir = std::env::temp_dir().join(format!("saule-icons-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let svg = dir.join("a.svg");
        fs::write(
            &svg,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#3478f6"/></svg>"##,
        )
        .unwrap();
        let pixmap = render(&svg).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (SIZE, SIZE));
        let corner = pixmap.pixel(0, 0).unwrap();
        let middle = pixmap.pixel(SIZE / 2, SIZE / 2).unwrap();
        assert_eq!(corner.alpha(), 255);
        assert_eq!((middle.red(), middle.green(), middle.blue()), (0x34, 0x78, 0xf6));
        let _ = fs::remove_file(&svg);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn a_name_that_is_nowhere_has_none() {
        assert!(find("no-such-icon-anywhere-at-all").is_none());
        assert!(find("").is_none());
    }
}

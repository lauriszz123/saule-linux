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
    let found = find(name);
    let source = found.first()?;
    let out = Path::new(FOLDER).join(format!("{id}.png"));
    let modified = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
    if let (Some(made), Some(changed)) = (modified(&out), modified(source)) {
        if made >= changed {
            return Some(out);
        }
    }
    // The best that draws something: one whose text needs a font that is
    // not here, say, is passed over for the next.
    let png = found.iter().find_map(|source| render(source, SIZE))?.encode_png().ok()?;
    if fs::create_dir_all(FOLDER).is_ok() {
        let _ = fs::set_permissions(FOLDER, fs::Permissions::from_mode(0o755));
    }
    let part = Path::new(FOLDER).join(format!(".{id}.{}", std::process::id()));
    fs::write(&part, png).ok()?;
    let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
    fs::rename(&part, &out).ok()?;
    Some(out)
}

/// The picture `source` drawn into the PNG `out`, larger than the Dock's: a
/// downloaded package's, for the App Store (`pkg face`).
pub fn draw(source: &Path, out: &Path) -> Option<()> {
    let png = render(source, SIZE * 4)?.encode_png().ok()?;
    fs::write(out, png).ok()
}

/// The files of the icon `name` of an app's item in the bar, best first:
/// in the app's own `folder`, where apps put theirs, and in the themes that
/// have the signs of a bar.
pub fn item(name: &str, folder: Option<&Path>) -> Vec<PathBuf> {
    let mut found = folder.map(|folder| crate::status::in_folder(folder, name)).unwrap_or_default();
    found.extend(find(name));
    if Path::new(name).is_absolute() || !found.is_empty() {
        return found;
    }
    const PLACES: [&str; 14] = [
        "hicolor/scalable/status", "hicolor/symbolic/apps", "hicolor/symbolic/status", "hicolor/48x48/status",
        "hicolor/32x32/status", "hicolor/24x24/status", "hicolor/22x22/status", "hicolor/16x16/status",
        "Adwaita/symbolic/status", "Adwaita/symbolic/devices", "Adwaita/symbolic/apps", "Adwaita/symbolic/actions",
        "breeze/status/22", "breeze/apps/22",
    ];
    for place in PLACES {
        for file in [format!("{name}.svg"), format!("{name}-symbolic.svg"), format!("{name}.png")] {
            let file = Path::new("/usr/share/icons").join(place).join(file);
            if file.is_file() {
                found.push(file);
            }
        }
    }
    found
}

/// The files of the icon called `name`, best first: a path itself, or
/// looked for.
fn find(name: &str) -> Vec<PathBuf> {
    if name.is_empty() {
        return Vec::new();
    }
    let given = Path::new(name);
    if given.is_absolute() {
        return if given.is_file() { vec![given.to_path_buf()] } else { Vec::new() };
    }
    let mut bases = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        bases.push(Path::new(&home).join(".local/share"));
    }
    bases.push(PathBuf::from("/usr/local/share"));
    bases.push(PathBuf::from("/usr/share"));
    bases.extend(crate::apps::flatpak_shares(std::env::var_os("HOME").as_deref().map(Path::new)));
    find_in(&bases, name)
}

/// The files of the icon called `name` in the folders `bases`.
fn find_in(bases: &[PathBuf], name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    // Some entries name the file (`tlauncher.png`), where the theme's rules
    // want what is before the dot.
    let name = [".png", ".svg", ".xpm"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name);

    for size in SIZES {
        for base in bases {
            for kind in ["svg", "png"] {
                let file = base.join("icons/hicolor").join(size).join("apps").join(format!("{name}.{kind}"));
                if file.is_file() {
                    found.push(file);
                }
            }
        }
    }
    // Of no theme and no size: put straight in `icons`, or in `pixmaps`.
    for base in bases {
        for folder in ["icons", "pixmaps"] {
            for kind in ["svg", "png"] {
                let file = base.join(folder).join(format!("{name}.{kind}"));
                if file.is_file() {
                    found.push(file);
                }
            }
        }
    }
    found
}

/// The most a picture is enlarged for the margin it leaves round its icon.
const MOST: f32 = 1.35;

/// How solid a pixel is (of 255) to be the icon's own, not its shadow's.
const SOLID: u8 = 200;

/// The icon at `source`, an SVG or a PNG, in the middle of a square of
/// `size`, as big as fits; nil where nothing of it shows. A clear margin
/// round it, which some pictures keep as a Mac's do (with a shadow in it),
/// is left out: the icon itself fills the square, as those drawn here do.
fn render(source: &Path, size: u32) -> Option<Pixmap> {
    let bytes = fs::read(source).ok()?;
    let picture = if source.extension().is_some_and(|e| e == "svg") {
        let mut options = usvg::Options::default();
        // Letters drawn as text (XTerm's "XT"): in this system's fonts.
        // Read only for such an icon, as the fonts are many.
        if bytes.windows(5).any(|w| w == b"<text") {
            options.fontdb_mut().load_system_fonts();
        }
        Picture::Drawn(Box::new(usvg::Tree::from_data(&bytes, &options).ok()?))
    } else {
        Picture::Pixels(Pixmap::decode_png(&bytes).ok()?)
    };
    // Looked at larger than it is shown, for its edges to be exact.
    let look = size * 4;
    let whole = picture.at(look, Transform::identity())?;
    if !whole.pixels().iter().any(|p| p.alpha() > 0) {
        return None;
    }
    let mut to = Transform::identity();
    if let Some((left, top, right, bottom)) = solid(&whole) {
        let side = look as f32;
        let grow = (side / (right - left).max(bottom - top)).clamp(1.0, MOST);
        if grow > 1.02 {
            let (x, y) = ((left + right) / 2.0, (top + bottom) / 2.0);
            let small = size as f32 / side;
            to = Transform::from_translate(-x * small, -y * small)
                .post_scale(grow, grow)
                .post_translate(size as f32 / 2.0, size as f32 / 2.0);
        }
    }
    picture.at(size, to)
}

/// The box round the solid pixels of `canvas`: left, top, right, bottom.
fn solid(canvas: &Pixmap) -> Option<(f32, f32, f32, f32)> {
    let wide = canvas.width() as usize;
    let mut found: Option<(usize, usize, usize, usize)> = None;
    for (i, pixel) in canvas.pixels().iter().enumerate() {
        if pixel.alpha() >= SOLID {
            let (x, y) = (i % wide, i / wide);
            let (l, t, r, b) = found.unwrap_or((x, y, x, y));
            found = Some((l.min(x), t.min(y), r.max(x), b.max(y)));
        }
    }
    found.map(|(l, t, r, b)| (l as f32, t as f32, r as f32 + 1.0, b as f32 + 1.0))
}

enum Picture {
    Drawn(Box<usvg::Tree>),
    Pixels(Pixmap),
}

impl Picture {
    /// Drawn as big as fits in the middle of a square of `side` pixels,
    /// then moved by `then`.
    fn at(&self, side: u32, then: Transform) -> Option<Pixmap> {
        let mut canvas = Pixmap::new(side, side)?;
        let (w, h) = match self {
            Picture::Drawn(tree) => (tree.size().width(), tree.size().height()),
            Picture::Pixels(picture) => (picture.width() as f32, picture.height() as f32),
        };
        let side = side as f32;
        let scale = side / w.max(h);
        let at = Transform::from_scale(scale, scale)
            .post_translate((side - w * scale) / 2.0, (side - h * scale) / 2.0)
            .post_concat(then);
        match self {
            Picture::Drawn(tree) => resvg::render(tree, at, &mut canvas.as_mut()),
            Picture::Pixels(picture) => {
                let paint = PixmapPaint {
                    quality: FilterQuality::Bicubic,
                    ..PixmapPaint::default()
                };
                canvas.draw_pixmap(0, 0, picture.as_ref(), &paint, at, None);
            }
        }
        Some(canvas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_named_as_a_file_is_found_where_makers_put_it() {
        let base = std::env::temp_dir().join(format!("saule-icons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let themed = base.join("icons/hicolor/128x128/apps");
        fs::create_dir_all(&themed).unwrap();
        fs::write(base.join("icons/tlauncher.png"), "x").unwrap();
        fs::write(themed.join("other.app.png"), "x").unwrap();
        let bases = [base.clone()];
        assert_eq!(find_in(&bases, "tlauncher.png"), [base.join("icons/tlauncher.png")]);
        assert_eq!(find_in(&bases, "tlauncher"), [base.join("icons/tlauncher.png")]);
        assert_eq!(find_in(&bases, "other.app"), [themed.join("other.app.png")]);
        let _ = fs::remove_dir_all(&base);
    }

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
        let pixmap = render(&svg, SIZE).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (SIZE, SIZE));
        let corner = pixmap.pixel(0, 0).unwrap();
        let middle = pixmap.pixel(SIZE / 2, SIZE / 2).unwrap();
        assert_eq!(corner.alpha(), 255);
        assert_eq!((middle.red(), middle.green(), middle.blue()), (0x34, 0x78, 0xf6));
        let _ = fs::remove_file(&svg);
        let _ = fs::remove_dir(&dir);
    }

    /// The box of the solid part of `body` (an SVG of 100) as rendered.
    fn box_of(name: &str, body: &str) -> (f32, f32, f32, f32) {
        let file = std::env::temp_dir().join(format!("saule-icons-{name}-{}.svg", std::process::id()));
        fs::write(&file, format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">{body}</svg>"##)).unwrap();
        let drawn = render(&file, SIZE).unwrap();
        let _ = fs::remove_file(&file);
        solid(&drawn).unwrap()
    }

    #[test]
    fn a_margin_round_the_icon_is_left_out() {
        let side = SIZE as f32;
        // As Claude's: a tenth clear on each side, a shadow in it.
        let shadow = r##"<rect x="6" y="8" width="88" height="88" opacity="0.2"/>"##;
        let mac = box_of("mac", &format!(r##"{shadow}<rect x="10" y="10" width="80" height="80" fill="#d97757"/>"##));
        assert_eq!(mac, (0.0, 0.0, side, side));
        // One that fills its picture is as it was.
        assert_eq!(box_of("full", r##"<rect width="100" height="100"/>"##), (0.0, 0.0, side, side));
        // Wide: it fills across, and stays in the middle.
        let wide = box_of("wide", r##"<rect x="10" y="30" width="80" height="40"/>"##);
        assert_eq!((wide.0, wide.2), (0.0, side));
        assert_eq!(wide.1, side - wide.3);
        // A small mark grows only so far.
        let small = box_of("small", r##"<rect x="40" y="40" width="20" height="20"/>"##);
        assert!(small.2 - small.0 < side * 0.2 * MOST + 2.0);
    }

    #[test]
    fn a_name_that_is_nowhere_has_none() {
        assert!(find("no-such-icon-anywhere-at-all").is_empty());
        assert!(find("").is_empty());
    }

    /// An icon that is only letters, as XTerm's.
    #[test]
    fn letters_are_drawn_in_the_system_s_fonts_and_nothing_is_none() {
        let dir = std::env::temp_dir().join(format!("saule-icons-text-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let text = dir.join("t.svg");
        fs::write(
            &text,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"><text x="2" y="44" style="font-size:52px;font-family:'DejaVu Serif';fill:#ff5e00">X</text></svg>"##,
        )
        .unwrap();
        let empty = dir.join("e.svg");
        fs::write(&empty, r##"<svg xmlns="http://www.w3.org/2000/svg" width="48" height="48"></svg>"##).unwrap();
        let drawn = render(&text, SIZE).unwrap();
        assert!(drawn.pixels().iter().filter(|p| p.alpha() > 0).count() > 100);
        assert!(render(&empty, SIZE).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}

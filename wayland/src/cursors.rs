//! The pointer over an app's window: one of Saule's own, or the app's
//! picture.
//!
//! An app that names its pointer (`wp_cursor_shape_v1`) has Saule's of that
//! name (`keys::cursor_name`). Most others, and every X11 app, load the
//! picture of a name from a cursor theme and show that: which name it was
//! is lost. So the theme they find is one of ours (`install`), whose
//! pictures say in their last row which pointer each stands for, too faint
//! to be seen; that pointer is shown in their place.
//!
//! What is left is a picture an app drew itself: a brush as large as it
//! paints, a game's sword. The window manager draws it at the pointer, from
//! a small window of the bridge's that is never shown as one; where it
//! cannot (`Display::places`), the pointer is the arrow. One with nothing in
//! it, which games hide the pointer with, is no pointer.

use std::path::Path;

use smithay::input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::compositor::with_states;

use crate::compose::{self, Area, Picture, SurfacePixels};
use crate::keys;
use crate::state::State;

/// The theme's name, and how large its pictures are: a size any whole scale
/// goes into.
const THEME: &str = "Saule";
const SIDE: usize = 24;

/// Saule's pointers, by the numbers the theme's pictures say.
const NAMES: [&str; 11] = [
    "arrow",
    "ibeam",
    "pointer",
    "hand",
    "grab",
    "crosshair",
    "resizeall",
    "resizeleftright",
    "resizeupdown",
    "resizenwse",
    "resizenesw",
];

/// The names cursors had before the web's, which X11 apps still use, and
/// the web's each stands for.
const OLDER: [(&str, CursorIcon); 57] = [
    ("left_ptr", CursorIcon::Default),
    ("arrow", CursorIcon::Default),
    ("top_left_arrow", CursorIcon::Default),
    ("right_ptr", CursorIcon::Default),
    ("X_cursor", CursorIcon::Default),
    ("dnd-none", CursorIcon::Grabbing),
    ("dnd-move", CursorIcon::Grabbing),
    ("dnd-copy", CursorIcon::Grabbing),
    ("dnd-link", CursorIcon::Grabbing),
    ("dnd-ask", CursorIcon::Grabbing),
    ("dnd-no-drop", CursorIcon::NoDrop),
    ("circle", CursorIcon::NotAllowed),
    ("crossed_circle", CursorIcon::NotAllowed),
    ("forbidden", CursorIcon::NotAllowed),
    ("watch", CursorIcon::Wait),
    ("left_ptr_watch", CursorIcon::Progress),
    ("half-busy", CursorIcon::Progress),
    ("question_arrow", CursorIcon::Help),
    ("whats_this", CursorIcon::Help),
    ("xterm", CursorIcon::Text),
    ("ibeam", CursorIcon::Text),
    ("hand", CursorIcon::Pointer),
    ("hand1", CursorIcon::Pointer),
    ("hand2", CursorIcon::Pointer),
    ("pointing_hand", CursorIcon::Pointer),
    ("openhand", CursorIcon::Grab),
    ("closedhand", CursorIcon::Grabbing),
    ("cross", CursorIcon::Crosshair),
    ("cross_reverse", CursorIcon::Crosshair),
    ("tcross", CursorIcon::Crosshair),
    ("diamond_cross", CursorIcon::Crosshair),
    ("plus", CursorIcon::Cell),
    ("fleur", CursorIcon::Move),
    ("size_all", CursorIcon::Move),
    ("sizing", CursorIcon::Move),
    ("left_side", CursorIcon::WResize),
    ("right_side", CursorIcon::EResize),
    ("left_tee", CursorIcon::WResize),
    ("right_tee", CursorIcon::EResize),
    ("sb_h_double_arrow", CursorIcon::EwResize),
    ("h_double_arrow", CursorIcon::EwResize),
    ("size_hor", CursorIcon::EwResize),
    ("split_h", CursorIcon::ColResize),
    ("top_side", CursorIcon::NResize),
    ("bottom_side", CursorIcon::SResize),
    ("top_tee", CursorIcon::NResize),
    ("bottom_tee", CursorIcon::SResize),
    ("sb_v_double_arrow", CursorIcon::NsResize),
    ("v_double_arrow", CursorIcon::NsResize),
    ("size_ver", CursorIcon::NsResize),
    ("split_v", CursorIcon::RowResize),
    ("top_left_corner", CursorIcon::NwResize),
    ("bottom_right_corner", CursorIcon::SeResize),
    ("size_fdiag", CursorIcon::NwseResize),
    ("top_right_corner", CursorIcon::NeResize),
    ("bottom_left_corner", CursorIcon::SwResize),
    ("size_bdiag", CursorIcon::NeswResize),
];

const WEB: [CursorIcon; 34] = [
    CursorIcon::Default,
    CursorIcon::ContextMenu,
    CursorIcon::Help,
    CursorIcon::Pointer,
    CursorIcon::Progress,
    CursorIcon::Wait,
    CursorIcon::Cell,
    CursorIcon::Crosshair,
    CursorIcon::Text,
    CursorIcon::VerticalText,
    CursorIcon::Alias,
    CursorIcon::Copy,
    CursorIcon::Move,
    CursorIcon::NoDrop,
    CursorIcon::NotAllowed,
    CursorIcon::Grab,
    CursorIcon::Grabbing,
    CursorIcon::EResize,
    CursorIcon::NResize,
    CursorIcon::NeResize,
    CursorIcon::NwResize,
    CursorIcon::SResize,
    CursorIcon::SeResize,
    CursorIcon::SwResize,
    CursorIcon::WResize,
    CursorIcon::EwResize,
    CursorIcon::NsResize,
    CursorIcon::NeswResize,
    CursorIcon::NwseResize,
    CursorIcon::ColResize,
    CursorIcon::RowResize,
    CursorIcon::AllScroll,
    CursorIcon::ZoomIn,
    CursorIcon::ZoomOut,
];

/// What the last row of the theme's pictures begins with, before the number:
/// the colours of its pixels, each as good as see-through.
const MARK: [u32; 8] = [5, 2, 7, 1, 6, 3, 0, 4];

/// `three` bits as a pixel's colours, 1 of 255 each.
fn faint(three: u32) -> u32 {
    0x0100_0000 | (three >> 2 & 1) << 16 | (three >> 1 & 1) << 8 | (three & 1)
}

/// The theme's picture for Saule's pointer `number`: an arrow, for whatever
/// may show it as it is, and the number in its last row.
fn picture(number: usize) -> Vec<u32> {
    let mut pixels = vec![0; SIDE * SIDE];
    for y in 0..17 {
        for x in 0..=y.min(16 - y / 2) {
            let edge = x == 0 || x == y || y == 16 || x == 16 - y / 2;
            pixels[y * SIDE + x] = if edge { 0xFFFF_FFFF } else { 0xFF00_0000 };
        }
    }
    let said = MARK.into_iter().chain([number as u32 >> 3, number as u32 & 7]);
    for (pixel, three) in pixels[(SIDE - 1) * SIDE..].iter_mut().zip(said) {
        *pixel = faint(three);
    }
    pixels
}

/// The pointer a theme's picture says it stands for.
fn said((w, h): (usize, usize), pixels: &[u32]) -> Option<&'static str> {
    if (w, h) != (SIDE, SIDE) || pixels.len() != SIDE * SIDE {
        return None;
    }
    let row = &pixels[(SIDE - 1) * SIDE..];
    if !MARK.iter().zip(row).all(|(&three, &pixel)| pixel == faint(three)) {
        return None;
    }
    let number = (0..64).find(|n| row[8] == faint(n >> 3) && row[9] == faint(n & 7))?;
    NAMES.get(number as usize).copied()
}

/// A cursor file (Xcursor's format) of one picture.
fn file(pixels: &[u32]) -> Vec<u8> {
    const IMAGE: u32 = 0xFFFD_0002;
    let side = SIDE as u32;
    let head = [16, 0x1_0000, 1, IMAGE, side, 28, 36, IMAGE, side, 1, side, side, 0, 0, 0];
    let words = head.iter().chain(pixels).flat_map(|word| word.to_le_bytes());
    b"Xcur".iter().copied().chain(words).collect()
}

/// The theme put among the icons of the person at `home`, and made theirs
/// where they have chosen none: where apps look, a Flatpak's too.
pub fn install(home: &Path) -> std::io::Result<()> {
    let icons = home.join(".local/share/icons");
    let at = icons.join(THEME);
    let folder = at.join("cursors");
    if !at.join("index.theme").exists() {
        std::fs::create_dir_all(&folder)?;
        let number = |name: &str| NAMES.iter().position(|n| *n == name).unwrap_or(0);
        for (i, _) in NAMES.iter().enumerate() {
            std::fs::write(folder.join(format!("saule-{i}")), file(&picture(i)))?;
        }
        let names = WEB.iter().map(|icon| (icon.name(), *icon)).chain(OLDER);
        for (name, icon) in names {
            let link = folder.join(name);
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(format!("saule-{}", number(keys::cursor_name(icon))), link)?;
        }
        // Last: with it, the theme is whole.
        std::fs::write(at.join("index.theme"), format!("[Icon Theme]\nName={THEME}\nHidden=true\n"))?;
    }
    let chosen = icons.join("default");
    if !chosen.exists() {
        std::fs::create_dir_all(&chosen)?;
        std::fs::write(chosen.join("index.theme"), format!("[Icon Theme]\nInherits={THEME}\n"))?;
    }
    Ok(())
}

/// What the pointer is to be.
#[derive(Debug, Clone, PartialEq)]
enum Look {
    Named(&'static str),
    /// The app's picture, its hot spot at that pixel.
    Drawn(i32, i32),
}

#[derive(Default)]
pub struct Cursors {
    /// What the app under the pointer asked for, where that is a picture.
    drawn: Option<WlSurface>,
    due: Option<CursorImageStatus>,
    /// The window its picture is in for the window manager, and its size.
    window: Option<(u64, (usize, usize))>,
    picture: Picture,
    /// What was last said, and of which window.
    told: Option<(u64, String)>,
}

impl Cursors {
    /// The app under the pointer wants it to be `image`, from the next time
    /// windows are drawn.
    pub fn wants(&mut self, image: CursorImageStatus) {
        self.drawn = match &image {
            CursorImageStatus::Surface(surface) => Some(surface.clone()),
            _ => None,
        };
        self.due = Some(image);
    }

    /// What is shown is made out anew, as where a drag begins and ends.
    pub fn again(&mut self) {
        self.due.get_or_insert(CursorImageStatus::default_named());
    }

    /// `surface` has a new picture: the pointer's, where it is its.
    pub fn changed(&mut self, surface: &WlSurface) {
        if self.drawn.as_ref() == Some(surface) {
            self.due = Some(CursorImageStatus::Surface(surface.clone()));
        }
    }
}

impl State {
    /// The pointer shown as the app under it wants, where that changed.
    pub fn show_cursor(&mut self) {
        let Some(key) = self.under else {
            return;
        };
        if let Some((icon, corner)) = self.drag.icon.clone() {
            let moved = self.cursors.told.as_ref().is_none_or(|(told, _)| *told != key);
            if self.cursors.due.is_none() && !moved && !compose::has_changed(&icon) {
                return;
            }
            if let Some(look) = self.look_of_dragged(&icon, corner, key) {
                self.cursors.due = None;
                return self.tell_cursor(key, look);
            }
        }
        let look = match self.cursors.due.take() {
            Some(CursorImageStatus::Named(icon)) => Look::Named(keys::cursor_name(icon)),
            Some(CursorImageStatus::Hidden) => Look::Named("none"),
            Some(CursorImageStatus::Surface(surface)) => match self.look_of(&surface, key) {
                Some(look) => look,
                None => return,
            },
            None => return,
        };
        self.tell_cursor(key, look);
    }

    fn tell_cursor(&mut self, key: u64, look: Look) {
        let name = match look {
            Look::Named(name) => name.to_string(),
            Look::Drawn(x, y) => match self.cursors.window.and_then(|(key, _)| self.display.id(key)) {
                Some(id) => format!("picture:{id}:{x}:{y}"),
                None => "arrow".into(),
            },
        };
        let told = Some((key, name));
        if told != self.cursors.told {
            self.cursors.told = told;
            if let Some((key, name)) = &self.cursors.told {
                self.display.set_cursor(*key, name);
            }
        }
    }

    /// What `surface` is as the pointer over window `key`: None while it has
    /// no picture.
    fn look_of(&mut self, surface: &WlSurface, key: u64) -> Option<Look> {
        if !surface.is_alive() {
            return None;
        }
        self.surface_drawn(surface);
        compose::read_gpu(surface);
        let look = with_states(surface, |states| {
            let pixels = states.data_map.get::<SurfacePixels>()?.borrow();
            if pixels.data.is_empty() {
                return None;
            }
            if let Some(name) = said((pixels.w, pixels.h), &pixels.data) {
                return Some(Look::Named(name));
            }
            if !pixels.opaque && pixels.data.iter().all(|pixel| pixel >> 24 == 0) {
                return Some(Look::Named("none"));
            }
            let at = states.data_map.get::<CursorImageSurfaceData>().map(|c| c.lock().unwrap().hotspot).unwrap_or_default();
            Some(Look::Drawn(at.x, at.y))
        });
        compose::release(surface);
        let Some(Look::Drawn(x, y)) = look else {
            return look;
        };
        if !self.display.places(key) {
            return Some(Look::Named("arrow"));
        }
        let unit = self.by_key(key).map_or(1.0, |at| self.unit(at));
        let targets: Vec<_> = compose::placed(surface, (0, 0).into())
            .into_iter()
            .map(|(surface, at)| (surface.clone(), compose::target(&surface, at, unit)))
            .collect();
        let whole = targets.iter().fold(Area::of(0, 0, 0, 0), |all, (_, t)| all.union(t.area));
        let size = (whole.x1.max(1) as usize, whole.y1.max(1) as usize);
        let window = self.picture_window(size)?;
        let area = self.cursors.picture.draw(targets, size, true);
        if let (Some(area), Some(frame)) = (area, &self.cursors.picture.frame) {
            let part = (area != frame.whole()).then_some(area);
            self.display.show(window, &frame.data, size.0, size.1, part);
        }
        Some(Look::Drawn(compose::pixels_in(x, unit), compose::pixels_in(y, unit)))
    }
}

impl State {
    /// The window the pointer's picture is in, for one of `size`.
    fn picture_window(&mut self, size: (usize, usize)) -> Option<u64> {
        let (window, before) = match self.cursors.window {
            Some(window) => window,
            None => (self.display.open("\tcursor", size.0 as i64, size.1 as i64, false)?, (0, 0)),
        };
        if before != size {
            self.display.see_through(window, size);
        }
        self.cursors.window = Some((window, size));
        Some(window)
    }

    /// The pointer over window `key` with what an app drags, its picture
    /// `icon`, whose corner is `corner` from it: None while it has none.
    fn look_of_dragged(&mut self, icon: &WlSurface, corner: (i32, i32), key: u64) -> Option<Look> {
        if !icon.is_alive() || !self.display.places(key) {
            return None;
        }
        self.surface_drawn(icon);
        let unit = self.by_key(key).map_or(1.0, |at| self.unit(at));
        let targets: Vec<_> = compose::placed(icon, corner.into())
            .into_iter()
            .map(|(surface, at)| (surface.clone(), compose::target(&surface, at, unit)))
            .filter(|(_, target)| !target.area.is_empty())
            .collect();
        if targets.is_empty() {
            return None;
        }
        let (arrow, (aw, ah)) = arrow(self.scale)?;
        let whole = targets.iter().fold(Area::of(0, 0, aw as i32, ah as i32), |all, (_, t)| all.union(t.area));
        let size = ((whole.x1 - whole.x0) as usize, (whole.y1 - whole.y0) as usize);
        let targets = targets.into_iter().map(|(surface, target)| (surface, target.from((whole.x0, whole.y0)))).collect();
        let mut picture = Picture::default();
        picture.draw(targets, size, true);
        let mut pixels = picture.frame.take()?.data;
        for (y, row) in arrow.chunks_exact(aw).enumerate() {
            for (x, pixel) in row.iter().enumerate() {
                let at = (y as i32 - whole.y0) as usize * size.0 + (x as i32 - whole.x0) as usize;
                pixels[at] = compose::over(*pixel, pixels[at]);
            }
        }
        let window = self.picture_window(size)?;
        self.display.show(window, &pixels, size.0, size.1, None);
        // The next of an app's own is made out from nothing.
        self.cursors.picture = Picture::default();
        Some(Look::Drawn(-whole.x0, -whole.y0))
    }
}

/// An arrow for a screen of `scale`, and how large it is: the system's own
/// is not shown with a picture.
fn arrow(scale: f64) -> Option<(Vec<u32>, (usize, usize))> {
    use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
    let (w, h) = ((13.0 * scale).ceil() as u32, (20.0 * scale).ceil() as u32);
    let mut canvas = Pixmap::new(w, h)?;
    let mut path = PathBuilder::new();
    path.move_to(1.0, 1.0);
    for (x, y) in [(1.0, 15.5), (4.4, 12.4), (6.8, 18.2), (9.2, 17.2), (6.8, 11.5), (11.6, 11.5)] {
        path.line_to(x, y);
    }
    path.close();
    let path = path.finish()?;
    let to = Transform::from_scale(scale as f32, scale as f32);
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.set_color(Color::BLACK);
    canvas.fill_path(&path, &paint, FillRule::Winding, to, None);
    paint.set_color(Color::WHITE);
    canvas.stroke_path(&path, &paint, &Stroke { width: 1.0, ..Stroke::default() }, to, None);
    let pixels = canvas.pixels().iter().map(|p| u32::from_be_bytes([p.alpha(), p.red(), p.green(), p.blue()]));
    Some((pixels.collect(), (w as usize, h as usize)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_themes_picture_says_which_pointer_it_is() {
        for (i, name) in NAMES.iter().enumerate() {
            assert_eq!(said((SIDE, SIDE), &picture(i)), Some(*name));
            // Nothing in it that could not be drawn: no colour past its alpha.
            assert!(picture(i).iter().all(|p| [16, 8, 0].iter().all(|s| (p >> s & 0xFF) <= p >> 24)));
        }
        assert_eq!(said((SIDE, SIDE), &vec![0; SIDE * SIDE]), None);
        assert_eq!(said((32, 32), &vec![0xFFFF_FFFF; 32 * 32]), None);
    }

    #[test]
    fn every_name_apps_ask_for_is_in_the_theme() {
        let home = std::env::temp_dir().join(format!("saule-cursors-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        install(&home).unwrap();
        // There already, and what the person has is left.
        install(&home).unwrap();
        let folder = home.join(".local/share/icons/Saule/cursors");
        for (name, pointer) in [("left_ptr", "arrow"), ("xterm", "ibeam"), ("text", "ibeam"), ("hand2", "pointer"), ("se-resize", "resizenwse")] {
            let bytes = std::fs::read(folder.join(name)).unwrap();
            assert_eq!(&bytes[..4], b"Xcur");
            let pixels: Vec<u32> = bytes[64..].chunks_exact(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
            assert_eq!(said((SIDE, SIDE), &pixels), Some(pointer), "{name}");
        }
        for name in WEB.iter().map(|icon| icon.name()).chain(OLDER.map(|(name, _)| name)) {
            assert!(folder.join(name).exists(), "{name}");
        }
        assert!(home.join(".local/share/icons/default/index.theme").exists());
        let _ = std::fs::remove_dir_all(&home);
    }
}

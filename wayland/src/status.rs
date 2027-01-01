//! Linux apps' items in the bar (`tray.rs`), shown: each a window of the
//! display server's that the window manager draws there, as it does menus
//! (`popups.rs`). Its title says which it is, `"\tstatus\tKEY\tNAME"`, and
//! its frame is the app's picture. The window manager says what is done
//! to it, and opens the menu it is given (`statusMenu`), in its own style.

use std::path::{Path, PathBuf};

use resvg::tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};
use resvg::usvg;

use crate::saule::Said;
use crate::state::State;
use crate::tray::{At, Icon, Item, Line, News, Order, Tray};

/// How high the bar draws an item, in points, and the clear edge left round
/// a picture in it.
const HIGH: f64 = 18.0;
const EDGE: f64 = 1.0;

/// What the bar's own words are drawn in, over a dark one and a light one.
const ON_DARK: u8 = 0xff;
const ON_LIGHT: u8 = 0x1d;

struct Shown {
    at: At,
    item: Item,
    /// The display server's window it is in.
    key: u64,
    title: String,
}

#[derive(Default)]
pub struct Status {
    tray: Option<Tray>,
    shown: Vec<Shown>,
    /// What the pictures were drawn for: the scale, and a dark bar or not.
    drawn: (f64, bool),
}

impl Status {
    pub fn start(&mut self) {
        self.tray = Tray::start();
    }

    pub fn fd(&self) -> Option<i32> {
        self.tray.as_ref().map(Tray::fd)
    }

    /// The processes that have an item.
    pub fn pids(&self) -> Vec<i32> {
        self.shown.iter().map(|shown| shown.item.pid).collect()
    }

    /// The app of process `pid`'s item asked whether it answers.
    pub fn ping(&self, pid: i32) {
        for shown in self.shown.iter().filter(|shown| shown.item.pid == pid) {
            self.order(Order::Ping(shown.at.clone()));
        }
    }

    fn order(&self, order: Order) {
        if let Some(tray) = &self.tray {
            tray.order(order);
        }
    }
}

impl State {
    /// What the apps said of their items since the last time.
    pub fn status_due(&mut self) {
        let news = self.status.tray.as_ref().map(Tray::news).unwrap_or_default();
        for each in news {
            match each {
                News::Item(at, item) => self.item_shown(at, item),
                News::Answers(at) => {
                    if let Some(shown) = self.status.shown.iter().find(|shown| shown.at == at) {
                        self.quit_answered(shown.item.pid);
                    }
                }
                News::Gone(at) => {
                    if let Some(i) = self.status.shown.iter().position(|shown| shown.at == at) {
                        self.display.close(self.status.shown.remove(i).key);
                    }
                }
                News::Menu(at, lines) => {
                    if let Some(shown) = self.status.shown.iter().find(|shown| shown.at == at) {
                        let lines = lines.into_iter().map(|line| match line {
                            Line::Rule => (String::new(), String::new(), true, false),
                            Line::Choice { id, title, enabled, checked } => (id.to_string(), title, enabled, checked),
                        });
                        self.display.status_menu(shown.key, &shown.item.name, lines.collect());
                    }
                }
            }
        }
        let now = (self.scale, self.looks.look.dark);
        if !self.status.shown.is_empty() && self.status.drawn != now {
            for i in 0..self.status.shown.len() {
                self.draw_item(i);
            }
        }
        self.status.drawn = now;
    }

    fn item_shown(&mut self, at: At, item: Item) {
        if !self.display.has_status() {
            return;
        }
        let process = std::fs::read_to_string(format!("/proc/{}/comm", item.pid)).unwrap_or_default();
        let plain = |text: &str| text.replace(['\t', '\n'], " ").trim().to_string();
        let name = if item.name.is_empty() { plain(&process) } else { plain(&item.name) };
        // Electron's all have the same id.
        let title = format!("\tstatus\t{} {}\t{name}", plain(&process), plain(&item.id));
        let i = match self.status.shown.iter().position(|shown| shown.at == at) {
            Some(i) => {
                let shown = &mut self.status.shown[i];
                if shown.title != title {
                    self.display.set_title(shown.key, &title);
                    shown.title = title;
                }
                let same = shown.item.icon == item.icon;
                shown.item = item;
                if same {
                    return;
                }
                i
            }
            None => {
                let side = (HIGH * self.scale).round() as i64;
                let Some(key) = self.display.open(&title, side, side, false) else {
                    return;
                };
                self.status.shown.push(Shown { at, item, key, title });
                self.status.shown.len() - 1
            }
        };
        self.draw_item(i);
    }

    fn draw_item(&mut self, i: usize) {
        let shown = &self.status.shown[i];
        let high = (HIGH * self.scale).round().max(1.0) as u32;
        let edge = (EDGE * self.scale).round() as u32;
        let ink = if self.looks.look.dark { ON_DARK } else { ON_LIGHT };
        let picture = source(&shown.item).and_then(|source| source.drawn(high, edge, ink));
        // None that can be drawn: a dot, which can be pressed all the same.
        let Some(picture) = picture.or_else(|| dot(high, ink)) else {
            return;
        };
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let pixels: Vec<u32> = picture
            .pixels()
            .iter()
            .map(|p| u32::from_be_bytes([p.alpha(), p.red(), p.green(), p.blue()]))
            .collect();
        self.display.see_through(shown.key, (w, h));
        self.display.show(shown.key, &pixels, w, h, None);
    }

    /// What the window manager said of the display server's window `key`:
    /// whether it is an item's.
    pub(crate) fn status_said(&mut self, key: u64, said: &Said) -> bool {
        let Some(shown) = self.status.shown.iter().find(|shown| shown.key == key) else {
            return false;
        };
        let at = shown.at.clone();
        let order = match said {
            Said::Button(1 | 3, true) => Order::Press(at),
            Said::Button(2, true) => Order::Middle(at),
            Said::Wheel(dx, dy) if dx.abs().max(dy.abs()) >= 0.5 => Order::Wheel(at, dx.round() as i32, dy.round() as i32),
            Said::Text(text) => match text.strip_prefix("menu") {
                Some(id) => Order::Chosen(at, id.trim().parse().ok()),
                None => return true,
            },
            _ => return true,
        };
        // It may show its window for it.
        if matches!(order, Order::Press(_) | Order::Chosen(_, Some(_))) {
            self.asks.opening();
        }
        self.status.order(order);
        true
    }
}

/// An item's picture as it is before it is drawn for the bar.
enum Source {
    Tree(Box<usvg::Tree>, bool),
    Pixels(Pixmap, bool),
}

fn source(item: &Item) -> Option<Source> {
    match &item.icon {
        Icon::Drawn(w, h, bytes) => {
            let mut picture = Pixmap::new(*w as u32, *h as u32)?;
            for (to, from) in picture.data_mut().chunks_exact_mut(4).zip(bytes.chunks_exact(4)) {
                let a = u16::from(from[0]);
                let part = |c: u8| ((u16::from(c) * a + 127) / 255) as u8;
                to.copy_from_slice(&[part(from[1]), part(from[2]), part(from[3]), from[0]]);
            }
            let plain = one_shade(&picture);
            Some(Source::Pixels(picture, plain))
        }
        Icon::Named(name, folder) => {
            let found = crate::icons::item(name, folder.as_deref());
            found.iter().find_map(|file| read(file)).or_else(|| own(item))
        }
        Icon::None => own(item),
    }
}

/// The icon of the app itself, for an item whose own is not to be had.
fn own(item: &Item) -> Option<Source> {
    let comm = std::fs::read_to_string(format!("/proc/{}/comm", item.pid)).unwrap_or_default();
    let names = [item.id.as_str(), comm.trim()];
    let apps = crate::apps::entries();
    let app = apps.iter().find(|app| names.iter().any(|name| app.id.eq_ignore_ascii_case(name) || app.class.eq_ignore_ascii_case(name)))?;
    crate::icons::item(&app.icon, None).iter().find_map(|file| read(file))
}

fn read(file: &PathBuf) -> Option<Source> {
    let bytes = std::fs::read(file).ok()?;
    let symbolic = file.file_stem().is_some_and(|name| name.to_string_lossy().ends_with("-symbolic"));
    if file.extension().is_some_and(|e| e == "svg") {
        let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).ok()?;
        return Some(Source::Tree(Box::new(tree), symbolic));
    }
    let picture = Pixmap::decode_png(&bytes).ok()?;
    let plain = symbolic || one_shade(&picture);
    Some(Source::Pixels(picture, plain))
}

impl Source {
    /// Drawn `high` pixels high with a clear `edge`, as wide as it is; one
    /// of a single shade in the bar's own, `ink`.
    fn drawn(self, high: u32, edge: u32, ink: u8) -> Option<Pixmap> {
        let inside = high.saturating_sub(edge * 2).max(1) as f32;
        let (w, h) = match &self {
            Source::Tree(tree, _) => (tree.size().width(), tree.size().height()),
            Source::Pixels(picture, _) => (picture.width() as f32, picture.height() as f32),
        };
        let scale = inside / h;
        let wide = (w * scale).ceil().clamp(1.0, 8.0 * inside) as u32 + edge * 2;
        let mut canvas = Pixmap::new(wide, high)?;
        let to = Transform::from_scale(scale, scale).post_translate(edge as f32, edge as f32);
        let plain = match self {
            Source::Tree(tree, plain) => {
                resvg::render(&tree, to, &mut canvas.as_mut());
                plain || one_shade(&canvas)
            }
            Source::Pixels(mut picture, plain) => {
                // By halves first: drawn at once much smaller, most of its
                // pixels would be passed over.
                while picture.height() as f32 >= inside * 2.0 && picture.width() > 1 {
                    picture = halved(&picture)?;
                }
                let (sx, sy) = ((wide - edge * 2) as f32 / picture.width() as f32, inside / picture.height() as f32);
                let to = Transform::from_scale(sx, sy).post_translate(edge as f32, edge as f32);
                let paint = PixmapPaint { quality: FilterQuality::Bicubic, ..PixmapPaint::default() };
                canvas.draw_pixmap(0, 0, picture.as_ref(), &paint, to, None);
                plain
            }
        };
        if !canvas.pixels().iter().any(|p| p.alpha() > 0) {
            return None;
        }
        if plain {
            for pixel in canvas.data_mut().chunks_exact_mut(4) {
                let c = ((u16::from(ink) * u16::from(pixel[3]) + 127) / 255) as u8;
                pixel[..3].fill(c);
            }
        }
        Some(canvas)
    }
}

fn halved(picture: &Pixmap) -> Option<Pixmap> {
    let (w, h) = (picture.width() / 2, picture.height() / 2);
    let mut half = Pixmap::new(w, h)?;
    let row = picture.width() as usize * 4;
    let data = picture.data();
    for (i, to) in half.data_mut().iter_mut().enumerate() {
        let (pixel, part) = (i / 4, i % 4);
        let (x, y) = (pixel % w as usize, pixel / w as usize);
        let at = y * 2 * row + x * 8 + part;
        let sum: u16 = [at, at + 4, at + row, at + row + 4].iter().map(|&i| u16::from(data[i])).sum();
        *to = ((sum + 2) / 4) as u8;
    }
    Some(half)
}

/// Whether a picture is drawn in one shade of grey, for a dark bar or a
/// light one: on the other it would hardly be seen.
fn one_shade(picture: &Pixmap) -> bool {
    let (mut least, mut most) = (255, 0);
    for pixel in picture.pixels().iter().filter(|p| p.alpha() >= 128) {
        let c = pixel.demultiply();
        let (low, high) = (c.red().min(c.green()).min(c.blue()), c.red().max(c.green()).max(c.blue()));
        if high - low > 16 {
            return false;
        }
        least = least.min(low);
        most = most.max(high);
    }
    // Filled to its edges it is a tile, and would be one of nothing.
    let solid = picture.pixels().iter().filter(|p| p.alpha() >= 128).count();
    most >= least && most - least <= 40 && solid * 10 < picture.pixels().len() * 9
}

fn dot(high: u32, ink: u8) -> Option<Pixmap> {
    use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder};
    let mut canvas = Pixmap::new(high, high)?;
    let middle = high as f32 / 2.0;
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.set_color(Color::from_rgba8(ink, ink, ink, 255));
    let round = PathBuilder::from_circle(middle, middle, middle / 2.0)?;
    canvas.fill_path(&round, &paint, FillRule::Winding, Transform::identity(), None);
    Some(canvas)
}

/// The files an item's icon `name` may be, best first: the app's own
/// `folder` of them before the themes'.
pub fn in_folder(folder: &Path, name: &str) -> Vec<PathBuf> {
    fn look(folder: &Path, name: &str, deep: usize, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if deep > 0 {
                    look(&path, name, deep - 1, found);
                }
            } else if path.file_stem().is_some_and(|stem| stem == name) && path.extension().is_some_and(|e| e == "svg" || e == "png") {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    // A theme's: its name, a size and a kind.
    look(folder, name, 3, &mut found);
    let size = |path: &PathBuf| std::fs::metadata(path).map_or(0, |m| m.len());
    found.sort_by_key(|path| (path.extension().is_none_or(|e| e != "svg"), std::cmp::Reverse(size(path))));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(side: usize, of: impl Fn(usize, usize) -> [u8; 4]) -> Item {
        let bytes = (0..side * side).flat_map(|i| of(i % side, i / side)).collect();
        let mut item = Item::default();
        item.icon = Icon::Drawn(side, side, bytes);
        item
    }

    #[test]
    fn a_white_mark_is_drawn_in_the_bar_s_ink_and_colours_are_kept() {
        let mark = picture(64, |x, _| if x < 32 { [255, 250, 250, 250] } else { [0, 0, 0, 0] });
        let drawn = source(&mark).unwrap().drawn(18, 1, ON_LIGHT).unwrap();
        assert_eq!((drawn.width(), drawn.height()), (18, 18));
        let pixel = drawn.pixel(4, 9).unwrap();
        assert_eq!((pixel.red(), pixel.alpha()), (ON_LIGHT, 255));
        assert_eq!(drawn.pixel(14, 9).unwrap().alpha(), 0);
        // The edge is clear.
        assert_eq!(drawn.pixel(0, 9).unwrap().alpha(), 0);
        let red = picture(64, |x, _| if x < 32 { [255, 200, 30, 30] } else { [0, 0, 0, 0] });
        let drawn = source(&red).unwrap().drawn(36, 2, ON_LIGHT).unwrap();
        let pixel = drawn.pixel(8, 18).unwrap();
        assert_eq!((pixel.red(), pixel.green(), pixel.blue()), (200, 30, 30));
    }

    #[test]
    fn a_picture_made_much_smaller_keeps_all_of_it() {
        // Every other column: a grey, not the one or the other.
        let stripes = picture(256, |x, _| if x % 2 == 0 { [255, 255, 0, 0] } else { [255, 0, 0, 255] });
        let drawn = source(&stripes).unwrap().drawn(16, 0, ON_DARK).unwrap();
        let pixel = drawn.pixel(8, 8).unwrap();
        assert!((120..=136).contains(&pixel.red()) && (120..=136).contains(&pixel.blue()), "{pixel:?}");
    }

    #[test]
    fn an_item_with_no_picture_has_a_dot() {
        assert!(source(&Item::default()).is_none());
        let dot = dot(18, ON_DARK).unwrap();
        assert_eq!((dot.pixel(9, 9).unwrap().alpha(), dot.pixel(0, 0).unwrap().alpha()), (255, 0));
    }
}

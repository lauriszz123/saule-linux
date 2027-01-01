use super::*;

/// The top left of an app's window, as it drew it with its buttons at the
/// left (Ubuntu 26.04's, Chromium's and Mozilla's own).
fn drawn(png: &[u8]) -> (Vec<u32>, usize, usize) {
    let picture = resvg::tiny_skia::Pixmap::decode_png(png).unwrap();
    let pixels = picture
        .pixels()
        .iter()
        .map(|p| u32::from(p.red()) << 16 | u32::from(p.green()) << 8 | u32::from(p.blue()))
        .collect();
    (pixels, picture.width() as usize, picture.height() as usize)
}

fn mirrored(pixels: &[u32], w: usize) -> Vec<u32> {
    pixels.chunks(w).flat_map(|row| row.iter().rev().copied()).collect()
}

#[test]
fn the_buttons_of_each_toolkit_are_found_where_they_are() {
    for (name, png, middle, across) in [
        ("libadwaita", &include_bytes!("frame/gnome.png")[..], 22, 108..=126),
        // Placed where Saule's are by `look.rs`, and as small as its signs
        // come: a cross 8 wide and, its ends faint, 6 high.
        ("libadwaita, with Saule's look", &include_bytes!("frame/adwaita-saule.png")[..], 22, 72..=86),
        ("GTK 3", &include_bytes!("frame/gtk3.png")[..], 22, 108..=126),
        ("Electron, drawn by GTK", &include_bytes!("frame/claude.png")[..], 21, 108..=126),
        ("Electron, drawn by itself", &include_bytes!("frame/code.png")[..], 17, 88..=100),
        ("Firefox", &include_bytes!("frame/firefox.png")[..], 21, 108..=130),
    ] {
        let (pixels, w, h) = drawn(png);
        let found = find(&pixels, w, h, 1.0, false).unwrap_or_else(|| panic!("{name}"));
        let (x, y, cw, ch) = found.cover.rect();
        assert!((middle * 2 - 3..=middle * 2 + 4).contains(&found.bar), "{name}: {found:?}");
        assert!((x, y) == (0, 0) && across.contains(&cw) && ch as i32 == found.bar, "{name}: {found:?}");
        // At the right the same, from the other side; and not looked for
        // where they are not to be.
        let other = mirrored(&pixels, w);
        let found = find(&other, w, h, 1.0, true).unwrap_or_else(|| panic!("{name}, at the right"));
        assert_eq!(found.cover.rect(), (w - cw, 0, cw, ch), "{name}");
        assert_eq!(find(&other, w, h, 1.0, false), None, "{name}");
    }
}

#[test]
fn an_app_written_right_to_left_has_them_at_the_other_end() {
    let (pixels, w, h) = drawn(include_bytes!("frame/adwaita-saule.png"));
    let there = find(&pixels, w, h, 1.0, false).unwrap();
    let found = find_mirrored(&mirrored(&pixels, w), w, h, 1.0, true).unwrap();
    assert_eq!((found.cover.rect().2, found.bar, found.right), (there.cover.rect().2, there.bar, true));
    // One that has its own at the right whatever it is told, in Windows'
    // order, is no such app; nor is a cross alone at the wrong end.
    let windows = Bar::new().cross(16, 20).square(36, 20).dot(52, 24, 9, 1);
    assert!(windows.found().is_some());
    assert_eq!(find_mirrored(&mirrored(&windows.pixels, W), W, H, 1.0, true), None);
    let alone = Bar::new().cross(16, 20);
    assert_eq!(find_mirrored(&mirrored(&alone.pixels, W), W, H, 1.0, true), None);
}

#[test]
fn they_are_found_on_a_screen_of_more_pixels_too() {
    let (pixels, w, h) = drawn(include_bytes!("frame/gnome.png"));
    let twice: Vec<u32> = (0..h * 2).flat_map(|y| (0..w * 2).map(move |x| (x, y))).map(|(x, y)| pixels[y / 2 * w + x / 2]).collect();
    assert_eq!(find(&twice, w * 2, h * 2, 2.0, false), find(&pixels, w, h, 1.0, false));
}

/// A bar `w` wide, `0x202024`, and what is drawn on it.
struct Bar {
    pixels: Vec<u32>,
}

const W: usize = 300;
const H: usize = 80;

impl Bar {
    fn new() -> Bar {
        Bar { pixels: vec![0x20_20_24; W * H] }
    }

    fn dot(mut self, x: usize, y: usize, w: usize, h: usize) -> Bar {
        for row in y..y + h {
            self.pixels[row * W + x..row * W + x + w].fill(0xee_ee_ee);
        }
        self
    }

    fn cross(mut self, x: usize, y: usize) -> Bar {
        for i in 0..9 {
            self = self.dot(x - 4 + i, y - 4 + i, 1, 1).dot(x + 4 - i, y - 4 + i, 1, 1);
        }
        self
    }

    fn square(self, x: usize, y: usize) -> Bar {
        self.dot(x - 4, y - 4, 9, 1).dot(x - 4, y + 4, 9, 1).dot(x - 4, y - 4, 1, 9).dot(x + 4, y - 4, 1, 9)
    }

    fn found(&self) -> Option<Found> {
        find(&self.pixels, W, H, 1.0, false)
    }
}

#[test]
fn signs_that_are_not_window_buttons_are_not_taken_for_them() {
    // A menu, back and forward: an app that has its buttons at the right.
    let menu = Bar::new().dot(12, 16, 12, 1).dot(12, 20, 12, 1).dot(12, 24, 12, 1).square(52, 20);
    assert_eq!(menu.found(), None);
    // Nothing at all, yet.
    assert_eq!(Bar::new().found(), None);
    // A tab with a cross to close it by, further in.
    assert_eq!(Bar::new().cross(120, 20).found(), None);
}

#[test]
fn a_dialog_s_one_button_is_enough_with_room_beside_it() {
    let alone = Bar::new().cross(16, 20).found().unwrap();
    assert_eq!((alone.cover.rect(), alone.bar), ((0, 0, REACH, 41), 41));
    // With something of the app's close by, Saule's would lie on it.
    assert_eq!(Bar::new().cross(16, 20).dot(50, 14, 30, 12).found(), None);
    // The three, a step apart, and the app's own after them kept clear.
    let three = Bar::new().cross(16, 20).dot(32, 24, 9, 1).square(56, 20).dot(84, 14, 30, 12);
    assert_eq!(three.found().unwrap().cover.rect(), (0, 0, REACH, 41));
}

#[test]
fn a_window_has_its_app_s_bar_until_it_is_known_to_have_no_place_for_the_buttons() {
    let size = (800, 600);
    let buttons = Bar::new().cross(16, 20).found();
    let mut read = Reading::new(None);
    assert_eq!((read.frame, read.wants(size)), (Frame::Bare, true));
    // An empty window at first, then its bar: never anything over it.
    read.take(size, None, false);
    assert_eq!((read.frame, read.unknown()), (Frame::Bare, true));
    read.take(size, buttons, false);
    assert_eq!((read.frame, read.unknown()), (Frame::Buttons(buttons.unwrap()), false));
    assert!(!read.wants(size) && read.wants((900, 600)), "looked at when it is another size");
    // Once there, they stay.
    read.take(size, None, false);
    assert_eq!(read.frame, Frame::Buttons(buttons.unwrap()));
    // Never found: Saule's bar, after a while; none over a dialog.
    for (little, frame) in [(false, Frame::Bar), (true, Frame::Bare)] {
        let mut read = Reading::new(None);
        read.unknown = Some(Instant::now() - PATIENCE);
        read.take(size, None, little);
        assert_eq!((read.frame, read.unknown()), (frame, false));
        // Its look changed: the same, until it is known again.
        read.anew();
        assert_eq!((read.frame, read.wants(size)), (frame, true));
    }
}

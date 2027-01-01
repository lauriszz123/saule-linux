//! An app's own bar (a GNOME app's, Chrome's, VS Code's) with Saule's
//! window buttons over it.
//!
//! The toolkits put their window buttons on the side they are told to
//! (`look.rs`), Saule's side. Nothing says over Wayland whether an app does,
//! nor where: a program can draw buttons of its own wherever it likes. So
//! they are looked for in what it drew (`find`): a cross, and beside it, a
//! step apart, a line and a square. Found, the window manager covers them
//! with the bar's own colour and draws its own there. Not found, an app that
//! asked for a window without a frame (Steam, Discord) has it as it drew it,
//! its own buttons where it put them; one that asked for nothing has Saule's
//! whole title bar over it.

use std::time::{Duration, Instant};

use crate::compose::Area;

/// How far into a bar, and how far down, buttons are looked for.
pub(crate) const WIDE: usize = 176;
pub(crate) const HIGH: usize = 60;

/// How much of the bar Saule's three buttons take, which what the app has
/// beside its own is to be clear of (saule-wm's `Chrome.reach`).
const REACH: usize = 72;

/// How long an app may take to draw its bar before it has none of its own:
/// Electron's show an empty window first.
const PATIENCE: Duration = Duration::from_millis(1500);

/// How often what is found is looked at again while the app draws.
const AGAIN: Duration = Duration::from_millis(500);

/// The buttons an app drew.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// What is covered, from the window's top left, in points.
    pub cover: Area,
    /// How high the bar is, by where they are in it.
    pub bar: i32,
    /// At the bar's right end: an app written right to left.
    pub right: bool,
}

/// Some of the pixels of a bar that stand out from it, touching.
#[derive(Clone, Copy, Debug)]
struct Blot {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Blot {
    fn w(&self) -> usize {
        self.right - self.left + 1
    }

    fn h(&self) -> usize {
        self.bottom - self.top + 1
    }

    /// Twice its middle, so that it is a whole number.
    fn middle(&self) -> (usize, usize) {
        (self.left + self.right, self.top + self.bottom)
    }
}

/// The corner of a window buttons are looked for in, seen from its own
/// side: mirrored where they are at the right.
struct Corner {
    w: usize,
    h: usize,
    /// How far each pixel is from the bar beside it.
    apart: Vec<u16>,
}

impl Corner {
    fn new(pixels: &[u32], w: usize, h: usize, unit: f64, right: bool) -> Option<Corner> {
        let points = |n: usize| (n as f64 / unit) as usize;
        let (cw, ch) = (WIDE.min(points(w)), HIGH.min(points(h)));
        if unit <= 0.0 || cw < REACH + 8 || ch < 20 || pixels.len() < w * h {
            return None;
        }
        // The pixel in the middle of each point.
        let on = |n: usize, all: usize| (((n as f64 + 0.5) * unit) as usize).min(all - 1);
        let at = |x: usize, y: usize| pixels[on(y, h) * w + if right { w - 1 - on(x, w) } else { on(x, w) }];
        let mut apart = Vec::with_capacity(cw * ch);
        for y in 0..ch {
            // The bar at the window's edge, past a line drawn round it.
            let bar = at(3, y);
            apart.extend((0..cw).map(|x| difference(at(x, y), bar)));
        }
        Some(Corner { w: cw, h: ch, apart })
    }

    /// The blots that stand out by more than `least`.
    fn blots(&self, least: u16) -> (Vec<bool>, Vec<Blot>) {
        let ink: Vec<bool> = self.apart.iter().map(|a| *a > least).collect();
        let mut seen = vec![false; ink.len()];
        let mut blots = Vec::new();
        let mut stack = Vec::new();
        for start in 0..ink.len() {
            if !ink[start] || seen[start] {
                continue;
            }
            let (x, y) = (start % self.w, start / self.w);
            let mut blot = Blot { left: x, top: y, right: x, bottom: y };
            seen[start] = true;
            stack.push((x, y));
            while let Some((x, y)) = stack.pop() {
                blot.left = blot.left.min(x);
                blot.right = blot.right.max(x);
                blot.top = blot.top.min(y);
                blot.bottom = blot.bottom.max(y);
                for ny in y.saturating_sub(1)..=(y + 1).min(self.h - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(self.w - 1) {
                        let i = ny * self.w + nx;
                        if ink[i] && !seen[i] {
                            seen[i] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }
            blots.push(blot);
        }
        (ink, blots)
    }

    /// Whether `blot` is a cross: its two diagonals, and nothing in the
    /// middle of its sides.
    fn cross(&self, ink: &[bool], b: &Blot) -> bool {
        let (w, h) = (b.w(), b.h());
        if !(6..=16).contains(&w) || w.abs_diff(h) > 2 {
            return false;
        }
        let near = |x: usize, y: usize| {
            (y.saturating_sub(1)..=y + 1)
                .any(|y| (x.saturating_sub(1)..=x + 1).any(|x| x < self.w && y < self.h && ink[y * self.w + x]))
        };
        let on = |x: usize, y: usize| ink[y * self.w + x];
        let (mx, my) = ((b.left + b.right) / 2, (b.top + b.bottom) / 2);
        let diagonals = (0..w).all(|i| near(b.left + i, b.top + i * (h - 1) / (w - 1)) && near(b.right - i, b.top + i * (h - 1) / (w - 1)));
        diagonals && !on(mx, b.top) && !on(mx, b.bottom) && !on(b.left, my) && !on(b.right, my)
    }

    /// Whether `blot` is a line, a minimise button's.
    fn line(b: &Blot) -> bool {
        (5..=16).contains(&b.w()) && b.h() <= 3
    }

    /// Whether `blot` is a square or a ring, empty in its middle: a
    /// maximise button's.
    fn square(&self, ink: &[bool], b: &Blot) -> bool {
        let (w, h) = (b.w(), b.h());
        if !(5..=16).contains(&w) || w.abs_diff(h) > 1 {
            return false;
        }
        let (mx, my) = ((b.left + b.right) / 2, (b.top + b.bottom) / 2);
        let on = |x: usize, y: usize| ink[y * self.w + x];
        !on(mx, my) && on(mx, b.top) && on(mx, b.bottom) && on(b.left, my) && on(b.right, my)
    }
}

/// How far two colours are apart: their most different part.
fn difference(a: u32, b: u32) -> u16 {
    (0..3).map(|i| ((a >> (8 * i)) as u8).abs_diff((b >> (8 * i)) as u8)).max().unwrap_or(0).into()
}

/// The buttons of a window whose app puts them at the end it was not
/// expected to: one written right to left where Saule is not, or the other
/// way about, as the toolkits mirror their whole bar. They come in the
/// mirrored order too: close, minimise and maximise from the edge in. A
/// program that has its own at the right whatever it is told has the last
/// two the other way round (Windows' order), and is not taken for one.
pub fn find_mirrored(pixels: &[u32], w: usize, h: usize, unit: f64, right: bool) -> Option<Found> {
    look(pixels, w, h, unit, right, true)
}

/// The window buttons drawn at the left (or `right`) of the bar at the top
/// of a window, `pixels` `w` by `h`, `unit` of them to a point: where
/// Saule's can stand over them, in points.
pub fn find(pixels: &[u32], w: usize, h: usize, unit: f64, right: bool) -> Option<Found> {
    look(pixels, w, h, unit, right, false)
}

/// `find`; or `find_mirrored`, where the three have to be in `order`.
fn look(pixels: &[u32], w: usize, h: usize, unit: f64, right: bool, order: bool) -> Option<Found> {
    let corner = Corner::new(pixels, w, h, unit, right)?;
    // The signs stand out the most of what is there; round them a button
    // can be a shade apart from its bar.
    let most = (0..corner.h.min(44))
        .flat_map(|y| corner.apart[y * corner.w + 4..y * corner.w + 56].iter())
        .copied()
        .max()
        .unwrap_or(0);
    if most < 30 {
        return None;
    }
    let (ink, blots) = corner.blots(most * 7 / 20);
    let cross = blots
        .iter()
        .filter(|b| (16..=80).contains(&b.middle().0) && (18..=72).contains(&b.middle().1))
        .find(|b| corner.cross(&ink, b))?;
    let (cx, cy) = cross.middle();
    // What else is in the bar beside it, nearest first.
    let mut beside: Vec<&Blot> = blots
        .iter()
        .filter(|b| b.left > cross.right && b.top * 2 < cy + 24 && b.bottom * 2 + 24 > cy)
        .collect();
    beside.sort_by_key(|b| b.left);
    // The other two, each a step on from the one before; a dialog's bar
    // has one of them, or none.
    let mut last = *cross;
    let mut step = None;
    let mut signs = Vec::new();
    let mut others = beside.iter().peekable();
    while let Some(b) = others.peek() {
        let (bx, by) = b.middle();
        let on = bx - last.middle().0;
        let sign = Corner::line(b) && by + 4 >= cy && by <= cy + 20 || corner.square(&ink, b) && by.abs_diff(cy) <= 4;
        let even = step.is_none_or(|s: usize| on.abs_diff(s) <= 6);
        if !sign || !even || !(36..=100).contains(&on) || (bx - cx) > 200 {
            break;
        }
        step = Some(on);
        signs.push(Corner::line(b));
        last = ***b;
        others.next();
    }
    if order && signs != [true, false] {
        return None;
    }
    // What comes next is the app's own, which is to be clear of Saule's.
    let next = others.peek().map_or(corner.w, |b| b.left);
    if next < REACH {
        return None;
    }
    let half = step.unwrap_or(40) / 4 + 2;
    let across = (last.right.max(last.middle().0 / 2 + half) + 1).max(REACH).min(next);
    let bar = cy as i32 + 1;
    let x = if right { (w as f64 / unit).round() as usize - across } else { 0 };
    Some(Found { cover: Area::of(x as i32, 0, across as i32, bar), bar, right })
}

/// What Saule draws over a window whose app draws its own bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Frame {
    /// Nothing: the app has it all, as it asked, or a little window has no
    /// bar at all.
    Bare,
    /// Its buttons, over the app's.
    Buttons(Found),
    /// Its whole title bar.
    Bar,
}

/// The frame of a window whose app draws its own, as it is made out.
#[derive(Debug)]
pub struct Reading {
    pub frame: Frame,
    /// Since when it is not known, and since when it has been looked at.
    unknown: Option<Instant>,
    looked: Option<Instant>,
    size: (usize, usize),
}

impl Reading {
    /// `known`: what its app's last window had.
    pub fn new(known: Option<Frame>) -> Reading {
        Reading { frame: known.unwrap_or(Frame::Bare), unknown: Some(Instant::now()), looked: None, size: (0, 0) }
    }

    /// The look changed, and the app is to put its buttons elsewhere: read
    /// anew, what is drawn staying until it is known.
    pub fn anew(&mut self) {
        self.unknown = Some(Instant::now());
        self.looked = None;
    }

    /// Whether what a window of `size` shows is to be looked at now.
    pub fn wants(&self, size: (usize, usize)) -> bool {
        self.size != size || self.unknown.is_some() || self.looked.is_none_or(|at| at.elapsed() >= AGAIN)
    }

    /// Whether it is not known yet: looked at again though the app has drawn
    /// nothing new.
    pub fn unknown(&self) -> bool {
        self.unknown.is_some()
    }

    /// How long until it is taken as it is, though the app has drawn nothing
    /// new to look at.
    pub fn due(&self) -> Option<Duration> {
        self.unknown.map(|since| PATIENCE.saturating_sub(since.elapsed()))
    }

    /// `found` in what a window of `size` shows. `bare`: one whose app asked
    /// for no frame, or that may have no bar (a dialog, a window of one
    /// size): with no buttons found, it is left as it is.
    pub fn take(&mut self, size: (usize, usize), found: Option<Found>, bare: bool) {
        self.looked = Some(Instant::now());
        self.size = size;
        match found {
            Some(found) => {
                self.unknown = None;
                self.frame = Frame::Buttons(found);
            }
            // Known once, they stay: a page over the app's bar for a while
            // does not take the window's buttons away.
            None if self.unknown.is_some_and(|since| since.elapsed() >= PATIENCE) => {
                self.unknown = None;
                self.frame = if bare { Frame::Bare } else { Frame::Bar };
            }
            None => {}
        }
    }
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;

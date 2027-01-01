//! A Wayland window as one picture: its surface, the subsurfaces in it,
//! and its popups (menus, lists), drawn together into a frame the size of
//! its window geometry: what the display server shows. A popup has a window
//! of its own where the window manager shows such (`popups.rs`), and is
//! otherwise drawn here, cut off at its window's edge.
//!
//! Only what changed is drawn again: each surface keeps the area its app
//! said it changed (its damage) until the window is drawn, and a window's
//! frame is kept between, so that a blinking caret costs its own few
//! pixels, not the window's, here and in the display server.
//!
//! A surface with a viewport (`wp_viewporter`: a video player's) is shown
//! as it says: the part of its pixels it names, at the size it names. Its
//! pixels are kept as the app drew them, and cropped and scaled as they
//! are drawn, since the viewport may change with no new pixels.
//!
//! Apps place and size things in points; a frame is in the screen's own
//! pixels, `unit` of them to a point. An app that draws at the screen's
//! scale has its pixels shown one for one; one that cannot is scaled.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::{
    with_states, with_surface_tree_upward, SubsurfaceCachedState, SurfaceAttributes, TraversalAction, SUBSURFACE_ROLE,
};
use smithay::wayland::compositor::SurfaceData;
use smithay::wayland::shell::xdg::SurfaceCachedState;
use smithay::wayland::viewporter::ViewportCachedState;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::reexports::wayland_server::protocol::wl_buffer::WlBuffer;
use std::cell::RefCell;

/// A surface's pixels as last committed (`0xAARRGGBB`, premultiplied), kept
/// in its data map: the client's buffer is given back at once.
#[derive(Default)]
pub struct Pixels {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u32>,
    pub opaque: bool,
    /// How many of its pixels the app draws to a point, whole ones
    /// (`set_buffer_scale`); 0 as 1.
    pub scale: i32,
    /// What changed since the window was last drawn, in its own pixels;
    /// None for nothing.
    pub changed: Option<Area>,
    /// Where the app drew on its chip: the buffer it drew in (`gpu.rs`),
    /// kept from it until it gives another, or until read here.
    pub gpu: Option<(Dmabuf, WlBuffer)>,
    /// What of that buffer is not in `data` yet.
    pub unread: Option<Area>,
    /// `data` was left behind altogether: frames went to the display
    /// server straight from the app's buffers. All of it is read next.
    pub behind: bool,
    /// Buffers the app is to have back once what is shown no longer
    /// comes from them.
    pub released: Vec<WlBuffer>,
}

/// A box of pixels, from `x0, y0` up to but not including `x1, y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Area {
    pub fn of(x: i32, y: i32, w: i32, h: i32) -> Area {
        Area { x0: x, y0: y, x1: x + w.max(0), y1: y + h.max(0) }
    }

    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }

    /// Both, and what is between.
    pub fn union(self, other: Area) -> Area {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        Area {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// What of it is inside `other`.
    pub fn within(self, other: Area) -> Area {
        Area {
            x0: self.x0.max(other.x0),
            y0: self.y0.max(other.y0),
            x1: self.x1.min(other.x1),
            y1: self.y1.min(other.y1),
        }
    }

    pub fn moved(self, by: Point<i32, Logical>) -> Area {
        Area { x0: self.x0 + by.x, y0: self.y0 + by.y, x1: self.x1 + by.x, y1: self.y1 + by.y }
    }

    /// The same in pixels of another size, whole ones all round it.
    pub fn times(self, (x, y): (f64, f64)) -> Area {
        let low = |v: i32, k: f64| (f64::from(v) * k).floor() as i32;
        let high = |v: i32, k: f64| (f64::from(v) * k).ceil() as i32;
        Area { x0: low(self.x0, x), y0: low(self.y0, y), x1: high(self.x1, x), y1: high(self.y1, y) }
    }

    /// Where it is and how big: x, y, w, h.
    pub fn rect(&self) -> (usize, usize, usize, usize) {
        (self.x0.max(0) as usize, self.y0.max(0) as usize, (self.x1 - self.x0).max(0) as usize, (self.y1 - self.y0).max(0) as usize)
    }
}

pub type SurfacePixels = RefCell<Pixels>;

/// What the window geometry of `surface` is: what the app says, else all
/// of its buffer.
pub fn geometry(surface: &WlSurface) -> Rectangle<i32, Logical> {
    with_states(surface, |states| {
        let said = states.cached_state.get::<SurfaceCachedState>().current().geometry;
        let size = states
            .data_map
            .get::<SurfacePixels>()
            .map(|p| {
                Shown::of(states, &p.borrow()).size
            })
            .unwrap_or((0, 0));
        said.unwrap_or_else(|| Rectangle::new((0, 0).into(), (size.0 as i32, size.1 as i32).into()))
    })
}

/// Each surface in the tree of `root` placed at `at`, in drawing order
/// (the lowest first), with where it is.
pub fn placed(root: &WlSurface, at: Point<i32, Logical>) -> Vec<(WlSurface, Point<i32, Logical>)> {
    let mut out = Vec::new();
    with_surface_tree_upward(
        root,
        at,
        |_, states, &at| {
            let mut at = at;
            if states.role == Some(SUBSURFACE_ROLE) {
                at += states.cached_state.get::<SubsurfaceCachedState>().current().location;
            }
            TraversalAction::DoChildren(at)
        },
        |surface, states, &at| {
            let mut at = at;
            if states.role == Some(SUBSURFACE_ROLE) {
                at += states.cached_state.get::<SubsurfaceCachedState>().current().location;
            }
            out.push((surface.clone(), at));
        },
        |_, _, _| true,
    );
    out
}

/// How a surface is shown: which part of its pixels (x, y, w, h), and how
/// big, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    src: (f64, f64, f64, f64),
    size: (usize, usize),
}

impl Shown {
    fn of(states: &SurfaceData, p: &Pixels) -> Shown {
        let view = *states.cached_state.get::<ViewportCachedState>().current();
        let scale = p.scale.max(1);
        let whole = (0.0, 0.0, p.w as f64, p.h as f64);
        // The part is named in points of the surface as drawn.
        let k = f64::from(scale);
        let src = view.src.map_or(whole, |r| (r.loc.x * k, r.loc.y * k, r.size.w * k, r.size.h * k));
        let size = match view.size() {
            Some(size) => (size.w.max(0) as usize, size.h.max(0) as usize),
            None => (p.w / scale as usize, p.h / scale as usize),
        };
        Shown { src, size }
    }
}

/// Where in a frame a surface is drawn, in the frame's pixels, and which
/// part of its own pixels is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub area: Area,
    src: (f64, f64, f64, f64),
    /// Its pixels are the frame's, one for one.
    plain: bool,
}

impl Target {
    fn of(shown: Shown, (w, h): (usize, usize), at: Point<i32, Logical>, unit: f64) -> Target {
        let edge = |points: i32| (f64::from(points) * unit).round() as i32;
        let (x, y) = (edge(at.x), edge(at.y));
        let mut area = Area {
            x0: x,
            y0: y,
            x1: edge(at.x + shown.size.0 as i32),
            y1: edge(at.y + shown.size.1 as i32),
        };
        // Both edges rounded, a surface may come out a pixel off what its
        // app drew for it: shown as drawn, not scaled by that pixel.
        let slack = i32::from(unit != 1.0);
        let whole = shown.src == (0.0, 0.0, w as f64, h as f64);
        let near = |drawn: usize, shown: i32| (drawn as i32 - shown).abs() <= slack;
        let plain = whole && near(w, area.x1 - area.x0) && near(h, area.y1 - area.y0);
        if plain {
            area = Area::of(x, y, w as i32, h as i32);
        }
        Target { area, src: shown.src, plain }
    }

    /// The same in a frame whose corner is at `corner` of this one.
    pub fn from(mut self, corner: (i32, i32)) -> Target {
        self.area = self.area.moved((-corner.0, -corner.1).into());
        self
    }

    /// Where `changed` of the surface's own pixels is in the frame.
    fn map(&self, changed: Area) -> Area {
        if self.plain {
            return changed.moved((self.area.x0, self.area.y0).into());
        }
        let (sx, sy, sw, sh) = self.src;
        if sw <= 0.0 || sh <= 0.0 {
            return self.area;
        }
        let kx = f64::from(self.area.x1 - self.area.x0) / sw;
        let ky = f64::from(self.area.y1 - self.area.y0) / sh;
        // A pixel more each way: what is scaled takes in its neighbours.
        let low = |v: i32, s: f64, k: f64| ((f64::from(v) - s - 1.0) * k).floor() as i32 - 1;
        let high = |v: i32, s: f64, k: f64| ((f64::from(v) - s + 1.0) * k).ceil() as i32 + 1;
        Area {
            x0: self.area.x0 + low(changed.x0, sx, kx),
            y0: self.area.y0 + low(changed.y0, sy, ky),
            x1: self.area.x0 + high(changed.x1, sx, kx),
            y1: self.area.y0 + high(changed.y1, sy, ky),
        }
        .within(self.area)
    }
}

fn target_in(states: &SurfaceData, p: &Pixels, at: Point<i32, Logical>, unit: f64) -> Target {
    Target::of(Shown::of(states, p), (p.w, p.h), at, unit)
}

/// Where `surface`, placed at `at`, is drawn in a frame of `unit` pixels
/// to a point; empty for one with no pixels.
pub fn target(surface: &WlSurface, at: Point<i32, Logical>, unit: f64) -> Target {
    with_states(surface, |states| match states.data_map.get::<SurfacePixels>() {
        Some(p) => target_in(states, &p.borrow(), at, unit),
        None => Target::of(Shown { src: (0.0, 0.0, 0.0, 0.0), size: (0, 0) }, (0, 0), at, unit),
    })
}

/// How big `surface` is shown, in points.
pub fn size_of(surface: &WlSurface) -> (usize, usize) {
    with_states(surface, |states| {
        states.data_map.get::<SurfacePixels>().map(|p| Shown::of(states, &p.borrow()).size).unwrap_or((0, 0))
    })
}

/// Whether `surface`, its corner at `at`, is what is at `point`: within it,
/// and where its app takes input at all (a video laid over a page takes
/// none, and the page has it).
pub fn takes(surface: &WlSurface, at: Point<i32, Logical>, point: Point<f64, Logical>) -> bool {
    let (w, h) = size_of(surface);
    if !Rectangle::<i32, Logical>::new(at, (w as i32, h as i32).into()).to_f64().contains(point) {
        return false;
    }
    with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let region = &attributes.current().input_region;
        region.as_ref().is_none_or(|region| region.contains((point - at.to_f64()).to_i32_floor::<i32>()))
    })
}

/// What of `surface`, drawn at `target`, changed since it was last drawn,
/// in the frame; and forgotten, as it is about to be drawn.
pub fn take_changed(surface: &WlSurface, target: &Target) -> Option<Area> {
    with_states(surface, |states| {
        let pixels = states.data_map.get::<SurfacePixels>()?;
        let changed = pixels.borrow_mut().changed.take()?;
        Some(target.map(changed))
    })
}

/// Whether `surface` has anything its window does not show yet.
/// How much of `surface`'s picture has changed since it was last drawn.
pub fn share_changed(surface: &WlSurface) -> f64 {
    with_states(surface, |states| {
        let pixels = states.data_map.get::<SurfacePixels>().map(|p| p.borrow());
        let share = |p: &Pixels| {
            let area = p.changed.map_or(0, |a| i64::from(a.x1 - a.x0) * i64::from(a.y1 - a.y0));
            area as f64 / (p.w * p.h).max(1) as f64
        };
        pixels.map_or(0.0, |p| share(&p))
    })
}

pub fn has_changed(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states.data_map.get::<SurfacePixels>().is_some_and(|p| p.borrow().changed.is_some())
    })
}

/// Where between two pixels each of `n` is taken from, `size` long from
/// `from` in a row of `len`: the first of the two, and how much of the
/// second, in 256ths. All of the nearest one where it is not `smooth`.
fn samples(from: f64, size: f64, n: usize, len: usize, smooth: bool) -> Vec<(usize, u32)> {
    let last = len.saturating_sub(1);
    (0..n)
        .map(|i| {
            let at = from + (i as f64 + 0.5) * size / n as f64;
            if !smooth {
                return ((at as usize).min(last), 0);
            }
            let at = (at - 0.5).clamp(0.0, last as f64);
            (at as usize, ((at - at.floor()) * 256.0) as u32)
        })
        .collect()
}

/// `a` and `b` mixed, `k` 256ths of it `b`: each of the four parts.
fn mix(a: u32, b: u32, k: u32) -> u32 {
    if k == 0 || a == b {
        return a;
    }
    let two = |a: u32, b: u32| ((a * (256 - k) + b * k) >> 8) & 0x00FF_00FF;
    two(a & 0x00FF_00FF, b & 0x00FF_00FF) | (two((a >> 8) & 0x00FF_00FF, (b >> 8) & 0x00FF_00FF) << 8)
}

/// Bring `surface`'s pixels up to the app's GPU buffer, read by the
/// processor, and give the buffer back: it is to be drawn here.
pub fn read_gpu(surface: &WlSurface) {
    with_states(surface, |states| {
        let Some(pixels) = states.data_map.get::<SurfacePixels>() else {
            return;
        };
        let mut p = pixels.borrow_mut();
        let Some((dmabuf, buffer)) = p.gpu.take() else {
            return;
        };
        let whole = Area::of(0, 0, p.w as i32, p.h as i32);
        let area = if p.behind { Some(whole) } else { p.unread.take() };
        if let Some(area) = area {
            let (w, h) = (p.w, p.h);
            if !crate::gpu::read(&dmabuf, w, h, area, &mut p.data) {
                eprintln!("saule-wayland: an app's GPU buffer could not be read");
            }
        }
        p.unread = None;
        p.behind = false;
        p.released.push(buffer);
    });
}

/// `surface`'s GPU buffer, where it drew its last frame in one and shows it
/// pixel for pixel: what can go to the display server uncopied.
pub fn gpu_buffer(surface: &WlSurface, unit: f64) -> Option<(Dmabuf, WlBuffer)> {
    with_states(surface, |states| {
        let pixels = states.data_map.get::<SurfacePixels>()?;
        let p = pixels.borrow();
        if !target_in(states, &p, (0, 0).into(), unit).plain {
            return None;
        }
        p.gpu.clone()
    })
}

/// `surface`'s frame went to the display server from its GPU buffer: its
/// pixels here are left behind.
pub fn passed(surface: &WlSurface) {
    with_states(surface, |states| {
        if let Some(pixels) = states.data_map.get::<SurfacePixels>() {
            let mut p = pixels.borrow_mut();
            p.behind = true;
            p.unread = None;
            p.changed = None;
        }
    });
}

/// Give the app back the buffers `surface` is done with.
pub fn release(surface: &WlSurface) {
    with_states(surface, |states| {
        if let Some(pixels) = states.data_map.get::<SurfacePixels>() {
            for buffer in pixels.borrow_mut().released.drain(..) {
                buffer.release();
            }
        }
    });
}

/// A frame `w`×`h`, where nothing is opaque black (a window's), or
/// nothing at all (a menu's, which has round corners and a shadow).
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u32>,
    empty: u32,
}

impl Frame {
    pub fn new(w: usize, h: usize) -> Frame {
        Frame { w, h, data: vec![0xFF00_0000; w * h], empty: 0xFF00_0000 }
    }

    pub fn clear_glass(w: usize, h: usize) -> Frame {
        Frame { w, h, data: vec![0; w * h], empty: 0 }
    }

    /// All of it.
    pub fn whole(&self) -> Area {
        Area::of(0, 0, self.w as i32, self.h as i32)
    }

    /// Nothing in `area` again, to be drawn on.
    pub fn clear(&mut self, area: Area) {
        let (x, y, w, h) = area.within(self.whole()).rect();
        for row in y..y + h {
            self.data[row * self.w + x..row * self.w + x + w].fill(self.empty);
        }
    }

    /// Draw the pixels of `surface` at `target`, in `area` only.
    pub fn draw(&mut self, surface: &WlSurface, target: &Target, area: Area) {
        with_states(surface, |states| {
            let Some(pixels) = states.data_map.get::<SurfacePixels>() else {
                return;
            };
            let p = pixels.borrow();
            if target.plain {
                self.blit(&p, target.area.x0, target.area.y0, area);
            } else {
                self.stretch(&p, target, area);
            }
        });
    }

    /// The part of `p` a target names, as large as it is there. Pixels
    /// that go a whole number of times into one another are the nearest,
    /// as sharp as they were; others are mixed.
    fn stretch(&mut self, p: &Pixels, target: &Target, area: Area) {
        let into = target.area.within(area).within(self.whole());
        if into.is_empty() || p.w == 0 || p.h == 0 {
            return;
        }
        let (sx, sy, sw, sh) = target.src;
        let (w, h) = ((target.area.x1 - target.area.x0) as usize, (target.area.y1 - target.area.y0) as usize);
        let times = w as f64 / sw;
        let smooth = times.fract() != 0.0;
        let cols = samples(sx, sw, w, p.w, smooth);
        let rows = samples(sy, sh, h, p.h, smooth);
        let cols = &cols[(into.x0 - target.area.x0) as usize..(into.x1 - target.area.x0) as usize];
        for y in into.y0..into.y1 {
            let (row, down) = rows[(y - target.area.y0) as usize];
            let upper = &p.data[row * p.w..][..p.w];
            let lower = &p.data[(row + 1).min(p.h - 1) * p.w..][..p.w];
            let dst = &mut self.data[y as usize * self.w + into.x0 as usize..][..cols.len()];
            for (d, &(col, along)) in dst.iter_mut().zip(cols) {
                let next = (col + 1).min(p.w - 1);
                let src = if smooth {
                    mix(mix(upper[col], upper[next], along), mix(lower[col], lower[next], along), down)
                } else {
                    upper[col]
                };
                *d = if p.opaque { src | 0xFF00_0000 } else { over(src, *d) };
            }
        }
    }

    fn blit(&mut self, p: &Pixels, x: i32, y: i32, area: Area) {
        let into = Area::of(x, y, p.w as i32, p.h as i32).within(area).within(self.whole());
        if into.is_empty() {
            return;
        }
        let (dx, dy, w, h) = into.rect();
        let (sx, sy) = ((into.x0 - x) as usize, (into.y0 - y) as usize);
        for row in 0..h {
            let src = &p.data[(sy + row) * p.w + sx..][..w];
            let dst = &mut self.data[(dy + row) * self.w + dx..][..w];
            if p.opaque {
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = s | 0xFF00_0000;
                }
            } else {
                for (d, s) in dst.iter_mut().zip(src) {
                    *d = over(*s, *d);
                }
            }
        }
    }
}

/// How many points a window is that is to be `pixels` long, `unit` of them
/// to a point: so many that no pixel is left over, and no more.
pub fn points_in(pixels: i32, unit: f64) -> i32 {
    let points = (f64::from(pixels) / unit).round() as i32;
    if pixels_in(points, unit) < pixels {
        points + 1
    } else {
        points.max(1)
    }
}

pub fn pixels_in(points: i32, unit: f64) -> i32 {
    (f64::from(points) * unit).round() as i32
}

/// Surfaces drawn together, kept to draw only what changes: a window's
/// contents, or a menu's.
#[derive(Default)]
pub struct Picture {
    pub frame: Option<Frame>,
    /// Each surface drawn into it, and where: when any of that changes, it
    /// is all drawn again.
    layout: Vec<(WlSurface, Target)>,
}

impl Picture {
    /// Forgotten: drawn whole the next time.
    pub fn forget(&mut self) {
        self.frame = None;
        self.layout.clear();
    }

    /// `drawn`, the lowest first, in a frame of `w`×`h`, see-through where
    /// nothing is or not: what of the frame is new, None for nothing.
    pub fn draw(&mut self, drawn: Vec<(WlSurface, Target)>, (w, h): (usize, usize), glass: bool) -> Option<Area> {
        for (surface, _) in &drawn {
            read_gpu(surface);
        }
        let (mut frame, kept) = match self.frame.take() {
            Some(frame) if (frame.w, frame.h) == (w, h) => (frame, true),
            _ if glass => (Frame::clear_glass(w, h), false),
            _ => (Frame::new(w, h), false),
        };
        let mut area = None::<Area>;
        for (surface, target) in &drawn {
            if let Some(changed) = take_changed(surface, target) {
                area = Some(area.map_or(changed, |a| a.union(changed)));
            }
        }
        if !kept || self.layout != drawn {
            area = Some(frame.whole());
        }
        let area = area.map(|a| a.within(frame.whole())).filter(|a| !a.is_empty());
        if let Some(area) = area {
            frame.clear(area);
            for (surface, target) in &drawn {
                frame.draw(surface, target, area);
            }
        }
        for (surface, _) in &drawn {
            release(surface);
        }
        self.frame = Some(frame);
        self.layout = drawn;
        area
    }
}

/// `src` (premultiplied) over `dst`.
pub fn over(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    if a == 0xFF {
        return src;
    }
    if a == 0 {
        return dst;
    }
    let keep = 255 - a;
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let s = (src >> shift) & 0xFF;
        let d = (dst >> shift) & 0xFF;
        let c = (s + (d * keep + 127) / 255).min(255);
        out |= c << shift;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(src: (f64, f64, f64, f64), size: (usize, usize)) -> Shown {
        Shown { src, size }
    }

    #[test]
    fn half_see_through_white_over_black_is_grey() {
        assert_eq!(over(0x8080_8080, 0xFF00_0000), 0xFF80_8080);
        assert_eq!(over(0x0000_0000, 0xFF12_3456), 0xFF12_3456);
        assert_eq!(over(0xFFAB_CDEF, 0xFF00_0000), 0xFFAB_CDEF);
        // On nothing, a menu's shadow stays as see-through as it is.
        assert_eq!(over(0x8000_0000, 0), 0x8000_0000);
    }

    #[test]
    fn a_part_is_scaled_to_the_size_asked() {
        // 4×2: the right half (2×2) shown at 4×4, each pixel doubled.
        let p = Pixels { w: 4, h: 2, data: vec![1, 2, 3, 4, 5, 6, 7, 8], opaque: true, ..Pixels::default() };
        let mut frame = Frame::new(4, 4);
        let target = Target::of(shown((2.0, 0.0, 2.0, 2.0), (4, 4)), (4, 2), (0, 0).into(), 1.0);
        frame.stretch(&p, &target, frame.whole());
        let low: Vec<u32> = frame.data.iter().map(|p| p & 0xFF).collect();
        assert_eq!(low, vec![3, 3, 4, 4, 3, 3, 4, 4, 7, 7, 8, 8, 7, 7, 8, 8]);
    }

    #[test]
    fn an_app_drawing_at_the_screens_scale_is_shown_pixel_for_pixel() {
        for unit in [1.25, 1.5, 1.75, 2.0, 2.5] {
            for (at, size) in [((0, 0), (333, 217)), ((7, 13), (101, 55)), ((1, 1), (1, 1))] {
                let drawn = |points: usize| (points as f64 * unit).round() as usize;
                let buffer = (drawn(size.0), drawn(size.1));
                let whole = (0.0, 0.0, buffer.0 as f64, buffer.1 as f64);
                let target = Target::of(shown(whole, size), buffer, at.into(), unit);
                assert!(target.plain, "{size:?} at {unit}");
                let area = target.map(Area::of(3, 4, 5, 6));
                let edge = |points: i32| (f64::from(points) * unit).round() as i32;
                assert_eq!(area, Area::of(edge(at.0) + 3, edge(at.1) + 4, 5, 6));
            }
        }
    }

    #[test]
    fn what_changed_in_a_scaled_surface_is_drawn_again_where_it_is_shown() {
        // Twice as many pixels to a point as the app is shown at.
        let target = Target::of(shown((0.0, 0.0, 200.0, 100.0), (100, 50)), (200, 100), (10, 20).into(), 1.0);
        assert!(!target.plain);
        let area = target.map(Area::of(20, 20, 10, 10));
        assert!(area.x0 <= 20 && area.x1 >= 25 && area.y0 <= 30 && area.y1 >= 35, "{area:?}");
        assert!(area.x0 >= 17 && area.x1 <= 28, "more than what changed: {area:?}");
    }

    #[test]
    fn a_window_has_no_pixel_left_over_at_any_scale() {
        for unit in [1.0, 1.25, 1.5, 1.75, 2.0, 2.5] {
            for points in [1, 7, 333, 800, 1281] {
                assert_eq!(points_in(pixels_in(points, unit), unit), points, "at {unit}");
            }
            for pixels in 1..200 {
                let drawn = pixels_in(points_in(pixels, unit), unit);
                assert!(drawn >= pixels && f64::from(drawn - pixels) <= unit, "{pixels} at {unit}: {drawn}");
            }
        }
    }

    #[test]
    fn a_blit_past_the_edge_is_cut_off() {
        let mut frame = Frame::new(2, 2);
        let p = Pixels { w: 2, h: 2, data: vec![0xFF11_1111; 4], opaque: true, ..Pixels::default() };
        let whole = frame.whole();
        frame.blit(&p, 1, 1, whole);
        assert_eq!(frame.data, [0xFF00_0000, 0xFF00_0000, 0xFF00_0000, 0xFF11_1111]);
    }

    #[test]
    fn only_the_area_is_drawn() {
        let mut frame = Frame::new(3, 2);
        let p = Pixels { w: 3, h: 2, data: vec![0xFF22_2222; 6], opaque: true, ..Pixels::default() };
        frame.blit(&p, 0, 0, Area::of(1, 1, 5, 5));
        assert_eq!(frame.data, [0xFF00_0000, 0xFF00_0000, 0xFF00_0000, 0xFF00_0000, 0xFF22_2222, 0xFF22_2222]);
        frame.clear(Area::of(2, 1, 1, 1));
        assert_eq!(frame.data[5], 0xFF00_0000);
    }

    #[test]
    fn areas_join_and_cut() {
        let a = Area::of(0, 0, 2, 2).union(Area::of(5, 1, 1, 4));
        assert_eq!(a, Area { x0: 0, y0: 0, x1: 6, y1: 5 });
        assert_eq!(a.within(Area::of(1, 1, 2, 2)).rect(), (1, 1, 2, 2));
        assert!(Area::of(0, 0, 1, 1).within(Area::of(3, 3, 1, 1)).is_empty());
    }
}

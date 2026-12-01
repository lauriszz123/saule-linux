//! A Wayland window as one picture: its surface, the subsurfaces in it,
//! and its popups (menus, lists), drawn together into a frame the size of
//! its window geometry: what the display server shows. A popup reaching
//! past the window is cut off at its edge (the display server has no
//! popups of its own to put it in).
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

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::{
    with_states, with_surface_tree_upward, SubsurfaceCachedState, TraversalAction, SUBSURFACE_ROLE,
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
    /// What changed since the window was last drawn, where it is shown
    /// (the surface's own corner at 0, 0); None for nothing.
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
                let p = p.borrow();
                shown_size(states, &p)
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

/// The part of `p` a surface's viewport shows (x, y, w, h, in its pixels)
/// and how big it shows it; None where it shows all of it as it is.
fn viewport(states: &SurfaceData, p: &Pixels) -> Option<((f64, f64, f64, f64), (usize, usize))> {
    let view = *states.cached_state.get::<ViewportCachedState>().current();
    let size = view.size()?;
    let (w, h) = (size.w.max(0) as usize, size.h.max(0) as usize);
    let src = view
        .src
        .map(|r| (r.loc.x, r.loc.y, r.size.w, r.size.h))
        .unwrap_or((0.0, 0.0, p.w as f64, p.h as f64));
    if (w, h) == (p.w, p.h) && src == (0.0, 0.0, p.w as f64, p.h as f64) {
        return None;
    }
    Some((src, (w, h)))
}

/// How big a surface with pixels `p` is shown.
fn shown_size(states: &SurfaceData, p: &Pixels) -> (usize, usize) {
    viewport(states, p).map(|(_, size)| size).unwrap_or((p.w, p.h))
}

/// How big `surface` is shown.
pub fn size_of(surface: &WlSurface) -> (usize, usize) {
    with_states(surface, |states| {
        states.data_map.get::<SurfacePixels>().map(|p| shown_size(states, &p.borrow())).unwrap_or((0, 0))
    })
}

/// What of `surface` changed since it was last drawn, placed at `at`; and
/// forgotten, as it is about to be drawn. All of it where its viewport
/// crops or scales it.
pub fn take_changed(surface: &WlSurface, at: Point<i32, Logical>) -> Option<Area> {
    with_states(surface, |states| {
        let pixels = states.data_map.get::<SurfacePixels>()?;
        let mut p = pixels.borrow_mut();
        let changed = p.changed.take()?;
        let area = match viewport(states, &p) {
            Some((_, (w, h))) => Area::of(0, 0, w as i32, h as i32),
            None => changed,
        };
        Some(area.moved(at))
    })
}

/// The part `src` of `p`, scaled to `w`×`h` (each pixel the nearest).
fn scaled(p: &Pixels, src: (f64, f64, f64, f64), w: usize, h: usize) -> Pixels {
    let (sx, sy, sw, sh) = src;
    let mut data = Vec::with_capacity(w * h);
    if p.w == 0 || p.h == 0 {
        return Pixels { w, h, data: vec![0; w * h], ..Pixels::default() };
    }
    let cols: Vec<usize> = (0..w)
        .map(|x| ((sx + (x as f64 + 0.5) * sw / w as f64) as usize).min(p.w - 1))
        .collect();
    for y in 0..h {
        let row = ((sy + (y as f64 + 0.5) * sh / h as f64) as usize).min(p.h - 1) * p.w;
        data.extend(cols.iter().map(|&col| p.data[row + col]));
    }
    Pixels { w, h, data, opaque: p.opaque, ..Pixels::default() }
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
/// as it is (no viewport): what can go to the display server uncopied.
pub fn gpu_buffer(surface: &WlSurface) -> Option<(Dmabuf, WlBuffer)> {
    with_states(surface, |states| {
        let pixels = states.data_map.get::<SurfacePixels>()?;
        let p = pixels.borrow();
        if viewport(states, &p).is_some() {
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

/// A frame `w`×`h`, opaque black where nothing is.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u32>,
}

impl Frame {
    pub fn new(w: usize, h: usize) -> Frame {
        Frame { w, h, data: vec![0xFF00_0000; w * h] }
    }

    /// All of it.
    pub fn whole(&self) -> Area {
        Area::of(0, 0, self.w as i32, self.h as i32)
    }

    /// Opaque black again in `area`, to be drawn on.
    pub fn clear(&mut self, area: Area) {
        let (x, y, w, h) = area.within(self.whole()).rect();
        for row in y..y + h {
            self.data[row * self.w + x..row * self.w + x + w].fill(0xFF00_0000);
        }
    }

    /// Draw the pixels of `surface` with their top left at `at`, in
    /// `area` only.
    pub fn draw(&mut self, surface: &WlSurface, at: Point<i32, Logical>, area: Area) {
        with_states(surface, |states| {
            let Some(pixels) = states.data_map.get::<SurfacePixels>() else {
                return;
            };
            let p = pixels.borrow();
            match viewport(states, &p) {
                Some((src, (w, h))) => self.blit(&scaled(&p, src, w, h), at.x, at.y, area),
                None => self.blit(&p, at.x, at.y, area),
            }
        });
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

/// `src` (premultiplied) over `dst`.
fn over(src: u32, dst: u32) -> u32 {
    let a = src >> 24;
    if a == 0xFF {
        return src;
    }
    if a == 0 {
        return dst;
    }
    let keep = 255 - a;
    let mut out = 0xFF00_0000;
    for shift in [0, 8, 16] {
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

    #[test]
    fn half_see_through_white_over_black_is_grey() {
        assert_eq!(over(0x8080_8080, 0xFF00_0000), 0xFF80_8080);
        assert_eq!(over(0x0000_0000, 0xFF12_3456), 0xFF12_3456);
        assert_eq!(over(0xFFAB_CDEF, 0xFF00_0000), 0xFFAB_CDEF);
    }

    #[test]
    fn a_part_is_scaled_to_the_size_asked() {
        // 4×2: the right half (2×2) shown at 4×4, each pixel doubled.
        let p = Pixels { w: 4, h: 2, data: vec![1, 2, 3, 4, 5, 6, 7, 8], opaque: true, ..Pixels::default() };
        let out = scaled(&p, (2.0, 0.0, 2.0, 2.0), 4, 4);
        assert_eq!(out.data, vec![3, 3, 4, 4, 3, 3, 4, 4, 7, 7, 8, 8, 7, 7, 8, 8]);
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

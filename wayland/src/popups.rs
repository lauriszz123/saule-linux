//! Menus, lists and tooltips: what an app opens over its window.
//!
//! Each is a window of the display server's own, over the one it belongs
//! to and not in it: a menu of a small dialog, or one opened near a
//! window's edge, is seen whole. The window manager is told whose it is and
//! where in its title (`over_title`), draws it with no frame, and leaves the
//! keyboard with the window under it.
//!
//! An app places its menus itself, against its window, and knows nothing of
//! where that is on the screen. The window manager says (`Display::place`,
//! asked as a menu opens): a menu that would run off the screen is put on
//! its other side, moved or made shorter, as its app allows
//! (`xdg_positioner`), and an X11 app's, which allows nothing, is moved.
//!
//! A window manager that does not say has no such windows: menus are drawn
//! in the window they belong to, and kept inside it where they can be.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, XdgPopupSurfaceData};

use crate::compose::{self, Area, Picture, Target};
use crate::state::{Shell, State};

/// Where a window is, in the screen's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Its top left.
    pub at: (i32, i32),
    /// The part of the screen menus may cover.
    pub room: Area,
}

/// A popup shown in a window of its own.
pub struct Over {
    pub surface: WlSurface,
    /// The display server's window, by its key.
    pub key: u64,
    /// Its top left from that of the window it is over, in pixels.
    pub at: (i32, i32),
    size: (usize, usize),
    picture: Picture,
}

/// A popup of a window, where its app and the screen have it.
pub struct Placed {
    pub surface: WlSurface,
    /// Where its surface is drawn, in points of the window.
    pub origin: Point<i32, Logical>,
    /// The box it is, less any shadow round it.
    pub rect: Rectangle<i32, Logical>,
}

/// The title that says a window is a menu of window `parent`, `at` so far
/// from its corner. No other window's begins with a tab.
fn over_title(parent: i64, at: (i32, i32)) -> String {
    format!("\tpopup\t{parent}\t{}\t{}", at.0, at.1)
}

/// The box `rect` moved to be in `room` as far as it goes, its top left
/// before its bottom right.
pub fn slid(rect: Rectangle<i32, Logical>, room: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let side = |at: i32, long: i32, from: i32, size: i32| at.min(from + size - long).max(from);
    let x = side(rect.loc.x, rect.size.w, room.loc.x, room.size.w);
    let y = side(rect.loc.y, rect.size.h, room.loc.y, room.size.h);
    Rectangle::new((x, y).into(), rect.size)
}

/// The room menus have on the screen, in points of a window at `place`,
/// `unit` pixels each: whole ones.
fn room_from(place: Place, unit: f64) -> Rectangle<i32, Logical> {
    let low = |v: i32, from: i32| (f64::from(v - from) / unit).ceil() as i32;
    let high = |v: i32, from: i32| (f64::from(v - from) / unit).floor() as i32;
    let (x, y) = (low(place.room.x0, place.at.0), low(place.room.y0, place.at.1));
    let (right, bottom) = (high(place.room.x1, place.at.0), high(place.room.y1, place.at.1));
    Rectangle::new((x, y).into(), (right - x, bottom - y).into())
}

fn geometry_of(popup: &PopupSurface) -> Rectangle<i32, Logical> {
    with_states(popup.wl_surface(), |states| {
        let data = states.data_map.get::<XdgPopupSurfaceData>();
        data.map(|d| d.lock().unwrap().current.geometry).unwrap_or_default()
    })
}

impl State {
    /// How many pixels a point of window `at`'s app is: an X11 app counts in
    /// the screen's own.
    pub(crate) fn unit(&self, at: usize) -> f64 {
        match self.windows[at].toplevel {
            Shell::Xdg(_) => self.scale,
            Shell::X11(_) => 1.0,
        }
    }

    /// The room window `at`'s menus have, in points from its corner: the
    /// screen's, or, where menus are drawn in it, the window's own.
    fn room(&mut self, at: usize) -> Rectangle<i32, Logical> {
        let unit = self.unit(at);
        let key = self.windows[at].key;
        let room = self.display.place(key).map(|place| room_from(place, unit));
        self.windows[at].room = room;
        room.unwrap_or_else(|| {
            let size = self.windows[at].toplevel.wl_surface().map(|root| compose::geometry(&root).size);
            Rectangle::from_size(size.unwrap_or_default())
        })
    }

    /// Where `popup` is to be, from what its app allows and the room there
    /// is: said to it with its next configure.
    pub(crate) fn position(&mut self, popup: &PopupSurface, positioner: PositionerState) {
        let parent = popup.get_parent_surface();
        let mut rect = positioner.get_geometry();
        if let Some(at) = parent.as_ref().and_then(|parent| self.window_of(parent)) {
            let mut room = self.room(at);
            // A menu of a menu is placed against that one.
            let mut above = parent;
            while let Some(menu) = above.and_then(|s| self.windows[at].popups.iter().find(|p| *p.wl_surface() == s).cloned()) {
                room.loc -= geometry_of(&menu).loc;
                above = menu.get_parent_surface();
            }
            if room.size.w > 0 && room.size.h > 0 {
                rect = positioner.get_unconstrained_geometry(room);
            }
        }
        popup.with_pending_state(|state| {
            state.geometry = rect;
            state.positioner = positioner;
        });
    }

    /// Window `at`'s menu is about to be placed by its X11 app: where the
    /// screen ends is asked for, to move it by.
    pub(crate) fn x11_popup_opens(&mut self, at: usize) {
        self.room(at);
    }

    /// Window `at`'s popups, the lowest first, and where each is.
    pub(crate) fn popups_placed(&self, at: usize) -> Vec<Placed> {
        let window = &self.windows[at];
        let mut placed: Vec<Placed> = Vec::new();
        for popup in &window.popups {
            let parent = popup.get_parent_surface();
            let from = placed.iter().find(|p| Some(&p.surface) == parent.as_ref()).map(|p| p.rect.loc).unwrap_or_default();
            let said = geometry_of(popup);
            let rect = Rectangle::new(from + said.loc, said.size);
            let own = compose::geometry(popup.wl_surface());
            placed.push(Placed { surface: popup.wl_surface().clone(), origin: rect.loc - own.loc, rect });
        }
        // An X11 app's, where each is on the X screen against its window.
        if let Shell::X11(shown) = &window.toplevel {
            for popup in &window.x11_popups {
                let Some(surface) = popup.wl_surface() else {
                    continue;
                };
                let mut rect = crate::x11::over(popup.geometry(), shown.geometry());
                if let Some(room) = window.room {
                    rect = slid(rect, room);
                }
                placed.push(Placed { surface, origin: rect.loc, rect });
            }
        }
        placed
    }

    /// Window `at`'s popups `placed` shown, each in its window, and those of
    /// the ones that are gone closed.
    pub(crate) fn show_popups(&mut self, at: usize, placed: &[Placed]) {
        let unit = self.unit(at);
        let parent = self.windows[at].key;
        let mut over = std::mem::take(&mut self.windows[at].over);
        let there = |o: &Over| placed.iter().any(|p| p.surface == o.surface);
        for gone in over.extract_if(.., |o| !there(o)).collect::<Vec<_>>() {
            self.close_shown(gone.key);
        }
        for popup in placed {
            let drawn: Vec<(WlSurface, Target)> = compose::placed(&popup.surface, popup.origin)
                .into_iter()
                .map(|(surface, at)| (surface.clone(), compose::target(&surface, at, unit)))
                .collect();
            let whole = drawn.iter().fold(None, |all: Option<Area>, (_, t)| Some(all.map_or(t.area, |a| a.union(t.area))));
            // Nothing drawn yet, or no longer.
            let Some(whole) = whole.filter(|a| !a.is_empty()) else {
                if let Some(i) = over.iter().position(|o| o.surface == popup.surface) {
                    self.close_shown(over.remove(i).key);
                }
                continue;
            };
            let corner = (whole.x0, whole.y0);
            let size = ((whole.x1 - whole.x0) as usize, (whole.y1 - whole.y0) as usize);
            let i = match over.iter().position(|o| o.surface == popup.surface) {
                Some(i) => i,
                None => {
                    let Some(id) = self.display.id(parent) else {
                        break;
                    };
                    let title = over_title(id, corner);
                    let Some(key) = self.display.open(&title, size.0 as i64, size.1 as i64, false) else {
                        break;
                    };
                    let surface = popup.surface.clone();
                    over.push(Over { surface, key, at: corner, size: (0, 0), picture: Picture::default() });
                    over.len() - 1
                }
            };
            let shown = &mut over[i];
            if shown.at != corner {
                shown.at = corner;
                if let Some(id) = self.display.id(parent) {
                    self.display.set_title(shown.key, &over_title(id, corner));
                }
            }
            if shown.size != size {
                shown.size = size;
                self.display.see_through(shown.key, size);
            }
            let drawn = drawn.into_iter().map(|(surface, target)| (surface, target.from(corner))).collect();
            let area = shown.picture.draw(drawn, size, true);
            if let (Some(area), Some(frame)) = (area, &shown.picture.frame) {
                let part = (area != frame.whole()).then_some(area);
                self.display.show(shown.key, &frame.data, size.0, size.1, part);
            }
        }
        self.windows[at].over = over;
    }

    /// Window `at`'s popups' windows closed; their apps are not told.
    pub(crate) fn close_popups(&mut self, at: usize) {
        for over in std::mem::take(&mut self.windows[at].over) {
            self.close_shown(over.key);
        }
    }

    /// The window whose popup the display server's window `key` is, and
    /// where in it.
    pub(crate) fn over_by_key(&self, key: u64) -> Option<(usize, (i32, i32))> {
        self.windows
            .iter()
            .enumerate()
            .find_map(|(at, w)| w.over.iter().find(|o| o.key == key).map(|o| (at, o.at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_menu_running_off_the_screen_is_moved_onto_it() {
        let room = rect(-100, -50, 1000, 700);
        assert_eq!(slid(rect(10, 10, 200, 300), room), rect(10, 10, 200, 300));
        assert_eq!(slid(rect(850, 500, 200, 300), room), rect(700, 350, 200, 300));
        assert_eq!(slid(rect(-150, -80, 200, 300), room), rect(-100, -50, 200, 300));
        // Larger than the screen: its top left is what is seen.
        assert_eq!(slid(rect(0, 0, 2000, 900), room), rect(-100, -50, 2000, 900));
    }

    #[test]
    fn the_room_is_counted_from_the_window_in_whole_points() {
        let place = Place { at: (300, 200), room: Area { x0: 0, y0: 31, x1: 1920, y1: 1080 } };
        assert_eq!(room_from(place, 1.0), rect(-300, -169, 1920, 1049));
        let room = room_from(place, 1.25);
        assert_eq!(room, rect(-240, -135, 1536, 839));
        assert!(compose::pixels_in(room.loc.y, 1.25) + 200 >= 31);
    }

    #[test]
    fn a_menu_says_whose_it_is_and_where() {
        assert_eq!(over_title(12, (-30, 40)), "\tpopup\t12\t-30\t40");
    }
}

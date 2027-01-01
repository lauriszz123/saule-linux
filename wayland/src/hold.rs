//! The pointer held in place for a game that turns its view with the mouse
//! (Wayland's pointer constraints and relative pointer, which Xwayland uses
//! for X11 games too): the pointer stays where it is, and the game is told
//! how far the mouse went, however far that is.
//!
//! The display server does the holding, while the game's window has the
//! keyboard (`holdPointer`), and says how the pointer would have moved
//! (`moved`). A pointer it cannot hold (a pen, a virtual machine's, a
//! display server that is itself a window) still says where it is: how far
//! that is from where it was is what the game is told.
//!
//! Only the lock is given. A pointer to be kept inside a window
//! (`zwp_confined_pointer_v1`) is never said to be.

use smithay::input::pointer::{PointerHandle, RelativeMotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::utils::{Logical, Point};
use smithay::wayland::pointer_constraints::{
    with_pointer_constraint, PointerConstraint, PointerConstraintsHandler, PointerConstraintsState,
};
use smithay::wayland::relative_pointer::RelativePointerManagerState;
use smithay::{delegate_pointer_constraints, delegate_relative_pointer};

use crate::state::State;

/// The titles that say to the window manager that an app has the pointer
/// held, and no longer: what hides at the screen's edges stays away
/// meanwhile. No other window's begins with a tab.
const HOLDS: &str = "\thold\ton";
const HOLD_ENDS: &str = "\thold\toff";

pub struct Hold {
    _constraints: PointerConstraintsState,
    _relative: RelativePointerManagerState,
    /// The window it is held for, by its key.
    by: Option<u64>,
    /// Where in its window the pointer was last said to be.
    pub at: (f64, f64),
    pub touching: bool,
    pub pressed: bool,
}

impl Hold {
    pub fn new(dh: &DisplayHandle) -> Hold {
        Hold {
            _constraints: PointerConstraintsState::new::<State>(dh),
            _relative: RelativePointerManagerState::new::<State>(dh),
            by: None,
            at: (0.0, 0.0),
            touching: false,
            pressed: false,
        }
    }
}

impl State {
    /// The lock an app asked for on the surface under the pointer, given
    /// while its window has the keyboard and taken back when it has not;
    /// the display server told when that changes. Each turn of the main
    /// loop: an app letting go of its lock is not said otherwise.
    pub fn hold_due(&mut self) {
        let focused = |key: &u64| self.windows.iter().any(|w| w.key == *key && w.focused);
        let window = self.under.filter(focused);
        let pointer = self.pointer.clone();
        let locked = pointer.current_focus().is_some_and(|surface| {
            with_pointer_constraint(&surface, &pointer, |constraint| {
                let Some(constraint) = constraint.filter(|c| matches!(**c, PointerConstraint::Locked(_))) else {
                    return false;
                };
                match (window.is_some(), constraint.is_active()) {
                    (true, false) => constraint.activate(),
                    (false, true) => constraint.deactivate(),
                    _ => {}
                }
                window.is_some()
            })
        });
        let by = window.filter(|_| locked);
        if by != self.hold.by {
            if let Some(before) = std::mem::replace(&mut self.hold.by, by) {
                self.display.hold_pointer(before, false);
                self.say_hold(before, HOLD_ENDS);
            }
            if let Some(key) = by {
                self.display.hold_pointer(key, true);
                self.say_hold(key, HOLDS);
            }
        }
    }

    /// `said` of window `key`, and its own title after it.
    fn say_hold(&mut self, key: u64, said: &str) {
        if let Some(at) = self.windows.iter().position(|window| window.key == key) {
            self.display.set_title(key, said);
            self.say_title(at);
        }
    }

    /// The pointer is at (`x`, `y`) of window `at`: true where it is held
    /// for it, which is told how far that is from where it was. A finger
    /// put down somewhere else has not moved there.
    pub fn turned_to(&mut self, at: usize, x: f64, y: f64) -> bool {
        if self.hold.by != Some(self.windows[at].key) {
            return false;
        }
        let was = std::mem::replace(&mut self.hold.at, (x, y));
        let by = (x - was.0, y - was.1);
        if by != (0.0, 0.0) && (self.hold.pressed || !self.hold.touching) {
            self.turned(at, by, by);
        }
        true
    }

    /// The held pointer would have moved `by`, the mouse having gone `raw`.
    pub fn turned(&mut self, at: usize, by: (f64, f64), raw: (f64, f64)) {
        if self.hold.by != Some(self.windows[at].key) {
            return;
        }
        let unit = self.unit(at);
        let points = |(x, y): (f64, f64)| (x / unit, y / unit);
        let (by, raw) = (points(by), points(raw));
        let pointer = self.pointer.clone();
        // The surface that has the lock, whatever is over it by now.
        let focus = pointer.current_focus().map(|surface| (surface, Point::from((0.0, 0.0))));
        let event = RelativeMotionEvent {
            delta: by.into(),
            delta_unaccel: raw.into(),
            utime: self.start.elapsed().as_micros() as u64,
        };
        pointer.relative_motion(self, focus, &event);
        pointer.frame(self);
    }
}

impl PointerConstraintsHandler for State {
    /// Given by `hold_due`, the same turn.
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {}

    /// Where the app would have the pointer once it lets go: it is shown
    /// where it was held.
    fn cursor_position_hint(&mut self, _: &WlSurface, _: &PointerHandle<Self>, _: Point<f64, Logical>) {}
}

delegate_pointer_constraints!(State);
delegate_relative_pointer!(State);

//! A finger on an app's window, told to the app as one: it scrolls by it,
//! where a mouse held down and moved would mark text.
//!
//! The display server sends a finger as the pointer, and says that it is
//! one (`Said::Touch`). An app that has asked for touches (`wl_touch`) is
//! given those; any other, and X11 apps, the pointer, as before. The seat
//! has them from the first finger on: a screen that is never touched is
//! none to apps, some of which are laid out for fingers where there might
//! be any.

use smithay::input::touch::{DownEvent, MotionEvent, TouchHandle, UpEvent};
use smithay::input::SeatState;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::{wl_keyboard, wl_pointer, wl_seat, wl_touch};
use smithay::reexports::wayland_server::{
    delegate_dispatch, delegate_global_dispatch, Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::seat::{KeyboardUserData, PointerUserData, SeatGlobalData, SeatUserData, TouchUserData};

use crate::state::State;

#[derive(Default)]
pub struct Touch {
    handle: Option<TouchHandle<State>>,
    /// The apps that asked for touches.
    apps: Vec<ClientId>,
    /// A finger is down in an app that has it as one.
    pub down: bool,
}

impl State {
    /// The seat has touches, once there is a finger.
    pub(crate) fn fingers(&mut self) {
        if self.touch.handle.is_none() {
            self.touch.handle = Some(self.seat.add_touch());
        }
    }

    /// The finger, at the pointer in window `at`, put down or taken off:
    /// false where the app has it as the pointer.
    pub(crate) fn finger(&mut self, at: usize, down: bool) -> bool {
        let Some(handle) = self.touch.handle.clone() else {
            return false;
        };
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        if !down {
            return self.finger_up();
        }
        let unit = self.unit(at);
        let (x, y) = (self.hold.at.0 / unit, self.hold.at.1 / unit);
        let Some((surface, origin)) = self.surface_under(at, x, y) else {
            return false;
        };
        let asked = surface.client().is_some_and(|c| self.touch.apps.contains(&c.id()));
        if !asked || !self.hold.touching {
            return false;
        }
        self.touch.down = true;
        let event = DownEvent { slot: Some(0).into(), location: (x, y).into(), serial, time };
        handle.down(self, Some((surface, origin.to_f64())), &event);
        handle.frame(self);
        true
    }

    /// The finger taken off: false where there is none an app was told of.
    pub(crate) fn finger_up(&mut self) -> bool {
        let Some(handle) = self.touch.handle.clone().filter(|_| std::mem::take(&mut self.touch.down)) else {
            return false;
        };
        let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
        handle.up(self, &UpEvent { slot: Some(0).into(), serial, time });
        handle.frame(self);
        true
    }

    /// The finger moved to (`x`, `y`) of its window, in points.
    /// `over`: what is there, which only a drag is told of.
    pub(crate) fn finger_moved(&mut self, over: Option<(WlSurface, Point<f64, Logical>)>, (x, y): (f64, f64)) {
        if let Some(handle) = self.touch.handle.clone() {
            let time = self.time();
            // Where it was put down is what has it to the end.
            handle.motion(self, over, &MotionEvent { slot: Some(0).into(), location: (x, y).into(), time });
            handle.frame(self);
        }
    }

    /// The finger is the window manager's from now on: it moves the window.
    pub(crate) fn finger_taken(&mut self) {
        if !std::mem::take(&mut self.touch.down) {
            return;
        }
        let window = self.under.and_then(|key| self.by_key(key));
        if let (Some(handle), Some(at)) = (self.touch.handle.clone(), window) {
            // Smithay takes away only a finger that did something since the
            // last frame: it moves, to where it is.
            let (unit, time) = (self.unit(at), self.time());
            let location = (self.hold.at.0 / unit, self.hold.at.1 / unit).into();
            handle.motion(self, None, &MotionEvent { slot: Some(0).into(), location, time });
            handle.cancel(self);
        }
    }
}

delegate_global_dispatch!(State: [wl_seat::WlSeat: SeatGlobalData<State>] => SeatState<State>);
delegate_dispatch!(State: [wl_pointer::WlPointer: PointerUserData<State>] => SeatState<State>);
delegate_dispatch!(State: [wl_keyboard::WlKeyboard: KeyboardUserData<State>] => SeatState<State>);
delegate_dispatch!(State: [wl_touch::WlTouch: TouchUserData<State>] => SeatState<State>);

// Smithay's, but for who asks for touches, which it keeps to itself.
impl Dispatch<wl_seat::WlSeat, SeatUserData<State>> for State {
    fn request(
        state: &mut State,
        client: &Client,
        seat: &wl_seat::WlSeat,
        request: wl_seat::Request,
        data: &SeatUserData<State>,
        dh: &DisplayHandle,
        init: &mut DataInit<'_, State>,
    ) {
        let xwayland = client.get_data::<smithay::xwayland::XWaylandClientData>().is_some();
        if matches!(request, wl_seat::Request::GetTouch { .. }) && !xwayland && !state.touch.apps.contains(&client.id()) {
            state.touch.apps.push(client.id());
        }
        <SeatState<State> as Dispatch<wl_seat::WlSeat, SeatUserData<State>, State>>::request(
            state, client, seat, request, data, dh, init,
        );
    }

    fn destroyed(state: &mut State, client: ClientId, seat: &wl_seat::WlSeat, data: &SeatUserData<State>) {
        <SeatState<State> as Dispatch<wl_seat::WlSeat, SeatUserData<State>, State>>::destroyed(state, client, seat, data);
    }
}

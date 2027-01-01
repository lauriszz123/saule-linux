//! How large apps draw: at the scale everything else on the screen is
//! drawn at, chosen in Settings or by the screen itself.
//!
//! A Wayland app counts in points, and is told how many pixels one is
//! (`wp_fractional_scale_v1`; whole ones only in older apps, which are then
//! drawn smaller by `compose.rs`). An X11 app counts in the screen's
//! pixels, and is told how large to draw its text and controls, in the two
//! ways X11 has: the settings GTK reads (XSETTINGS) and the resource
//! `Xft.dpi`, which Qt, Wine and SDL read.

use smithay::delegate_fractional_scale;
use smithay::output::{Mode, Scale};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::utils::Transform;
use smithay::wayland::compositor::{send_surface_state, with_states};
use smithay::wayland::fractional_scale::{with_fractional_scale, FractionalScaleHandler, FractionalScaleManagerState};
use smithay::xwayland::XWaylandClientData;

use crate::compose;
use crate::state::{Shell, State};

pub struct Scales {
    _manager: FractionalScaleManagerState,
}

impl Scales {
    pub fn new(dh: &DisplayHandle) -> Scales {
        Scales { _manager: FractionalScaleManagerState::new::<State>(dh) }
    }
}

/// `scale` as an output says it.
pub fn output(scale: f64) -> Scale {
    if scale.fract() == 0.0 {
        Scale::Integer(scale as i32)
    } else {
        Scale::Fractional(scale)
    }
}

impl State {
    /// The size in points a Wayland app is told, given `size` pixels: the
    /// one it `fixed` where that is as good.
    pub(crate) fn points_told(&self, size: (i32, i32), fixed: Option<(i32, i32)>) -> (i32, i32) {
        let points = (compose::points_in(size.0, self.scale), compose::points_in(size.1, self.scale));
        crate::x11::given(points, fixed)
    }

    /// Tell `surface`'s app the scale to draw it at.
    pub(crate) fn scale_surface(&self, surface: &WlSurface) {
        // Xwayland's, which has none of its own.
        let xwayland = surface.client().is_some_and(|c| c.get_data::<XWaylandClientData>().is_some());
        if xwayland {
            return;
        }
        let scale = self.scale;
        with_states(surface, |states| {
            send_surface_state(surface, states, scale.ceil() as i32, Transform::Normal);
            with_fractional_scale(states, |said| said.set_preferred_scale(scale));
        });
        self.output.enter(surface);
    }

    /// Everything is drawn at `scale` from now on.
    pub(crate) fn rescale(&mut self, scale: f64) {
        if !(0.5..=8.0).contains(&scale) || scale == self.scale {
            return;
        }
        self.scale = scale;
        if let Some(mode) = self.output.current_mode() {
            self.tell_output(mode);
        }
        self.x11.tell_settings(scale, &self.looks.look);
        for at in 0..self.windows.len() {
            self.windows[at].dirty = true;
            let Shell::Xdg(toplevel) = self.windows[at].toplevel.clone() else {
                continue;
            };
            let popups: Vec<WlSurface> = self.windows[at].popups.iter().map(|p| p.wl_surface().clone()).collect();
            for root in popups.iter().chain([toplevel.wl_surface()]) {
                for (surface, _) in compose::placed(root, (0, 0).into()) {
                    self.scale_surface(&surface);
                }
            }
            // As many pixels are another number of points.
            if let Some(size) = self.windows[at].told {
                let size = self.points_told(size, self.windows[at].fixed);
                toplevel.with_pending_state(|state| state.size = Some(size.into()));
                if toplevel.is_initial_configure_sent() {
                    toplevel.send_pending_configure();
                }
            }
        }
    }

    /// Tell apps of the screen: Xwayland that it is as large as `mode`, in
    /// pixels, whatever the scale is.
    pub(crate) fn tell_output(&mut self, mode: Mode) {
        self.x11.counts_in(self.scale);
        self.output.change_current_state(Some(mode), None, Some(output(self.scale)), None);
        self.x11.counts_in(1.0);
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        self.scale_surface(&surface);
    }
}

delegate_fractional_scale!(State);

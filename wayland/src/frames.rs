//! Whose frame each window has, made out as it is drawn and said to the
//! window manager: the app's own bar with Saule's buttons over it
//! (`frame.rs`), Saule's whole title bar, or nothing.

use std::time::{Duration, Instant};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;

use crate::compose::Area;
use crate::frame::{find, find_mirrored, Found, Frame, Reading, HIGH, WIDE};
use crate::look::Buttons;
use crate::state::{Shell, State};

/// How long after a press on an app's bar its asking to be maximised is a
/// double click on that bar.
const PRESSED: Duration = Duration::from_millis(1000);

/// The title that says how much of an app's bar, at which end, is its
/// own window buttons, for the window manager to draw its own over. No
/// other window's begins with a tab.
fn cover_title(across: i32, right: bool) -> String {
    format!("\tcover\t{across}\t{}", if right { "right" } else { "left" })
}

/// `found`, in points of the app's, `unit` pixels each, in the screen's.
fn on_screen(found: Found, unit: f64, scale: f64) -> Found {
    let by = |v: i32| (f64::from(v) * unit / scale).round() as i32;
    let c = found.cover;
    Found { cover: Area { x0: by(c.x0), y0: by(c.y0), x1: by(c.x1), y1: by(c.y1) }, bar: by(found.bar), right: found.right }
}

/// The least the window of `shell` may be, in points, as its app says; 0
/// where it does not.
pub(crate) fn least(shell: &Shell, scale: f64) -> (i32, i32) {
    let (size, unit) = match shell {
        Shell::Xdg(toplevel) => {
            let said = with_states(toplevel.wl_surface(), |states| {
                states.cached_state.get::<SurfaceCachedState>().current().min_size
            });
            (Some(said), 1.0)
        }
        Shell::X11(window) => (window.min_size(), scale),
    };
    let points = |n: i32| (f64::from(n.max(0)) / unit).ceil() as i32;
    size.map_or((0, 0), |size| (points(size.w), points(size.h)))
}

impl State {
    /// How small window `at` may be made, said to the window manager where
    /// that is new: smaller, what its app draws is cut off.
    pub(crate) fn tell_least(&mut self, at: usize) {
        let said = least(&self.windows[at].toplevel, self.scale);
        // No more than the screen has.
        let (w, h) = self.screen;
        let most = |n: i32| (f64::from(n) / self.scale) as i32;
        let least = (said.0.min(most(w)), said.1.min(most(h)));
        let window = &mut self.windows[at];
        if window.fixed.is_none() && window.least != least {
            window.least = least;
            let title = format!("\tleast\t{}\t{}", least.0, least.1);
            self.display.set_title(window.key, &title);
            self.say_title(at);
        }
    }

    /// What window `at`'s app is called by what remembers its frame.
    fn app_said(&self, at: usize) -> String {
        self.windows[at].toplevel.names().swap_remove(0)
    }

    /// Whether window `at` is one that may well have no bar: a dialog, a
    /// picture shown while an app starts, a game as large as the screen.
    fn little(&self, at: usize) -> bool {
        let window = &self.windows[at];
        window.fixed.is_some()
            || match &window.toplevel {
                // A portal's dialog too, which could not name the window.
                shell @ Shell::Xdg(_) => self.is_over(shell, window.pid),
                Shell::X11(x11) => window.covering || x11.is_transient_for().is_some() || crate::x11::passing(x11),
            }
    }

    /// Whether window `at`'s app asked for a window without a frame, to
    /// draw it all itself: not one that said nothing of it.
    fn asked_bare(&self, at: usize) -> bool {
        match &self.windows[at].toplevel {
            Shell::Xdg(toplevel) => crate::state::frame_asked(toplevel.wl_surface()) == Some(true),
            // Only those draw their own at all (`draws_own_frame`).
            Shell::X11(_) => true,
        }
    }

    fn fills_screen(&self, at: usize) -> bool {
        match &self.windows[at].toplevel {
            Shell::Xdg(surface) => {
                surface.with_pending_state(|state| state.states.contains(xdg_toplevel::State::Fullscreen))
            }
            Shell::X11(window) => window.is_fullscreen(),
        }
    }

    /// Window `at` was drawn, `own` whether its app draws its frame: made
    /// out whose it has, and the window manager told where that is new.
    /// `chip` is what it shows where its app drew that on the chip.
    pub(crate) fn frame_drawn(&mut self, at: usize, own: bool, size: (usize, usize), chip: Option<&Dmabuf>) {
        self.tell_least(at);
        if !own {
            self.windows[at].reading = None;
            self.tell_frame(at, Frame::Bar);
            return;
        }
        if self.windows[at].reading.is_none() {
            // An app is most likely as it was the last time.
            let known = self.frames.get(&self.app_said(at)).copied().filter(|_| !self.little(at));
            self.windows[at].reading = Some(Reading::new(known));
        }
        let buttons = self.looks.look.buttons;
        let looked_at = !self.fills_screen(at);
        if buttons == Buttons::None {
            // The app has been told to have none, and Saule's bar stands
            // over every window.
            let frame = if self.windows[at].covering { Frame::Bare } else { Frame::Bar };
            self.tell_frame(at, frame);
            return;
        }
        let little = self.little(at);
        let asked = self.asked_bare(at);
        let (unit, scale) = (self.unit(at), self.scale);
        let Some(reading) = self.windows[at].reading.as_mut() else {
            return;
        };
        if looked_at && reading.wants(size) {
            let right = buttons == Buttons::Right;
            // At the other end only while they are looked for, or were
            // found there.
            let found_there = matches!(reading.frame, Frame::Buttons(found) if found.right != right);
            let elsewhere = reading.unknown() || found_there;
            let (w, h) = size;
            let look = |data: &[u32], w: usize, rows: usize, there: bool| {
                if there { find_mirrored(data, w, rows, unit, !right) } else { find(data, w, rows, unit, right) }
            };
            let found = match chip {
                Some(dmabuf) => {
                    let side = |there: bool| {
                        let corner = corner(w, unit, right != there).within(Area::of(0, 0, w as i32, h as i32));
                        let rows = corner.y1 as usize;
                        let mut data = vec![0; w * rows];
                        let read = crate::gpu::read(dmabuf, w, rows, corner, &mut data);
                        read.then(|| look(&data, w, rows, there)).flatten()
                    };
                    side(false).or_else(|| elsewhere.then(|| side(true)).flatten())
                }
                None => {
                    let frame = self.windows[at].picture.frame.as_ref();
                    frame.and_then(|frame| {
                        let side = |there: bool| look(&frame.data, frame.w, frame.h, there);
                        side(false).or_else(|| elsewhere.then(|| side(true)).flatten())
                    })
                }
            };
            let found = found.map(|found| on_screen(found, unit, scale));
            if let Some(reading) = self.windows[at].reading.as_mut() {
                reading.take(size, found, little || asked);
            }
        }
        let Some(reading) = &self.windows[at].reading else {
            return;
        };
        let (frame, known) = (reading.frame, !reading.unknown());
        if known && !little && looked_at {
            let app = self.app_said(at);
            if !app.is_empty() {
                self.frames.insert(app, frame);
            }
        }
        self.tell_frame(at, frame);
    }

    fn tell_frame(&mut self, at: usize, frame: Frame) {
        let window = &mut self.windows[at];
        let before = window.own_frame.replace(frame);
        if before == Some(frame) {
            return;
        }
        let key = window.key;
        let (bar, across, right) = match frame {
            Frame::Buttons(found) => (found.bar, found.cover.x1 - found.cover.x0, found.right),
            _ => (0, 0, false),
        };
        // Its buttons before its frame: the window is not seen without any.
        let had = matches!(before, Some(Frame::Buttons(_)));
        if had || bar > 0 {
            self.display.set_title(key, &cover_title(across, right));
            self.say_title(at);
            self.display.set_title_bar(key, bar);
        }
        let own = frame != Frame::Bar;
        if before.is_none_or(|b| (b != Frame::Bar) != own) {
            self.display.set_own_frame(key, own);
        }
    }

    /// Windows whose app has had long enough to draw its bar, looked at
    /// once more though it has drawn nothing new.
    pub fn frames_due(&mut self) {
        for at in 0..self.windows.len() {
            if self.frame_wait(at).is_some_and(|due| due.is_zero()) {
                self.windows[at].dirty = true;
            }
        }
    }

    /// How long until `frames_due`, where a window waits for it.
    pub(crate) fn frames_wait(&self) -> Option<Duration> {
        (0..self.windows.len()).filter_map(|at| self.frame_wait(at)).min()
    }

    /// The same for window `at`: not for one that is not looked at
    /// (`frame_drawn`), which would be due for good.
    fn frame_wait(&self, at: usize) -> Option<Duration> {
        let due = self.windows[at].reading.as_ref()?.due()?;
        (self.looks.look.buttons != Buttons::None && !self.fills_screen(at)).then_some(due)
    }

    /// The first app come that was not opened here (from the Terminal): what
    /// it looks like is written now, and changes as it runs.
    pub fn look_wanted(&mut self) {
        if !self.looks.used() {
            self.looks.opening();
        }
    }

    /// The look changed: the buttons may be on another side, or none.
    pub fn look_due(&mut self) {
        if !self.looks.changed() {
            return;
        }
        self.x11.tell_settings(self.scale, &self.looks.look);
        for window in &mut self.windows {
            if let Some(reading) = &mut window.reading {
                reading.anew();
                window.dirty = true;
            }
        }
    }

    /// Window `at`'s app asked to be maximised just now by a double click on
    /// its bar, where Saule's buttons are: what Settings says of a title bar
    /// double-clicked, and not always the zoom.
    pub(crate) fn bar_double_clicked(&self, at: usize) -> bool {
        let window = &self.windows[at];
        let Some(Frame::Buttons(found)) = window.own_frame else {
            return false;
        };
        window.pressed.is_some_and(|(when, y)| when.elapsed() < PRESSED && y < f64::from(found.bar) * self.scale)
    }

    /// Window `at` was pressed `y` pixels from its top.
    pub(crate) fn pressed_at(&mut self, at: usize, y: f64) {
        self.windows[at].pressed = Some((Instant::now(), y));
    }
}

/// Where buttons are looked for in a window `w` pixels across.
fn corner(w: usize, unit: f64, right: bool) -> Area {
    let across = (WIDE as f64 * unit).ceil() as i32 + 1;
    let down = (HIGH as f64 * unit).ceil() as i32 + 1;
    Area::of(if right { (w as i32 - across).max(0) } else { 0 }, 0, across, down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_found_in_an_x11_app_is_said_in_points_of_the_screen() {
        let found = Found { cover: Area::of(0, 0, 90, 40), bar: 40, right: false };
        assert_eq!(on_screen(found, 1.25, 1.25), found);
        assert_eq!(on_screen(found, 1.0, 1.25), Found { cover: Area::of(0, 0, 72, 32), bar: 32, right: false });
    }

    #[test]
    fn buttons_are_looked_for_on_the_side_they_were_asked_for() {
        assert_eq!(corner(1000, 1.0, false).rect(), (0, 0, 177, 61));
        assert_eq!(corner(1000, 1.0, true).rect(), (823, 0, 177, 61));
        assert_eq!(corner(100, 2.0, true).x0, 0);
    }

    #[test]
    fn a_window_manager_is_told_how_much_to_cover() {
        assert_eq!(cover_title(76, false), "\tcover\t76\tleft");
        assert_eq!(cover_title(90, true), "\tcover\t90\tright");
    }
}

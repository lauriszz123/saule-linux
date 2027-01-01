//! A picture is shown once it is drawn, and not before.
//!
//! An app commits its GPU buffer when it has told the chip what to draw in
//! it, which the chip may be long in doing: a game's graphics can even hang,
//! for the seconds its driver takes to give up on them. Whoever draws with
//! such a buffer waits for it. Were that the display server, the whole
//! screen would stand still with one app.
//!
//! So a commit with a buffer still being drawn is held back, and every later
//! one of that surface behind it, in order. The window keeps the picture it
//! has. The kernel makes the buffer's descriptor readable once it is drawn.

use std::os::fd::{AsRawFd, BorrowedFd};

use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{DisplayHandle, Resource};
use smithay::wayland::compositor::{
    add_blocker, add_pre_commit_hook, with_states, Blocker, BlockerState, BufferAssignment, CompositorHandler,
    SurfaceAttributes,
};
use smithay::wayland::dmabuf::get_dmabuf;

use crate::state::State;

/// The commits held back: whose, and the buffer each waits for.
#[derive(Default)]
pub struct Unfinished {
    held: Vec<(WlSurface, Dmabuf)>,
}

/// Holds a commit back until its buffer is drawn.
struct UntilDrawn(Dmabuf);

impl Blocker for UntilDrawn {
    fn state(&self) -> BlockerState {
        if drawn(&self.0) {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

/// Whether the chip has finished drawing in `buffer`.
fn drawn(buffer: &Dmabuf) -> bool {
    buffer.handles().all(readable)
}

/// Whether `fd` can be read now. What cannot be asked is taken to be: a
/// picture is never held back for good over it.
fn readable(fd: BorrowedFd) -> bool {
    let mut asked = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one pollfd over a descriptor `fd` holds open.
    unsafe { libc::poll(&mut asked, 1, 0) != 0 }
}

/// Have each commit of `surface` wait for the buffer it brings.
pub fn hold_back(surface: &WlSurface) {
    add_pre_commit_hook::<State, _>(surface, |state, _, surface| {
        let brought = with_states(surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            match attributes.pending().buffer.as_ref() {
                Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).ok().cloned(),
                _ => None,
            }
        });
        if let Some(buffer) = brought.filter(|b| !drawn(b)) {
            add_blocker(surface, UntilDrawn(buffer.clone()));
            state.unfinished.held.push((surface.clone(), buffer));
        }
    });
}

impl Unfinished {
    /// What becomes readable as the buffers waited for are drawn.
    pub fn fds(&self) -> Vec<i32> {
        self.held
            .iter()
            .flat_map(|(_, buffer)| buffer.handles().filter(|fd| !readable(*fd)).map(|fd| fd.as_raw_fd()))
            .collect()
    }
}

impl State {
    /// The commits whose buffers have been drawn by now, taken.
    pub fn unfinished_due(&mut self, dh: &DisplayHandle) {
        if self.unfinished.held.is_empty() {
            return;
        }
        let held = std::mem::take(&mut self.unfinished.held);
        let (ready, held): (Vec<_>, Vec<_>) = held.into_iter().partition(|(s, buffer)| !s.is_alive() || drawn(buffer));
        self.unfinished.held = held;
        for (surface, _) in ready {
            // None: its app has gone, and what it committed with it.
            if let Some(client) = surface.client() {
                self.client_compositor_state(&client).blocker_cleared(self, dh);
            }
        }
    }
}

//! A picture the graphics chip is still drawing is not shown, and nothing
//! waits for it but its window (`src/unfinished.rs`).
//!
//! Needs a chip whose drawing can be held up at will, which the kernel's
//! `vgem` is: skipped, saying so, where there is none.

mod wl;
mod x11;

use std::fs::File;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};

use wayland_client::delegate_noop;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_shm::Format;
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::{Flags, ZwpLinuxBufferParamsV1};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;
use wl::{App, Client};
use x11::Bridge;

const SIZE: (i32, i32) = (320, 200);
const WHITE: u32 = 0xFFFF_FFFF;

delegate_noop!(Client: ignore ZwpLinuxDmabufV1);
delegate_noop!(Client: ignore ZwpLinuxBufferParamsV1);

/// `vgem`'s calls, as its header has them (`drm/vgem_drm.h`, `drm/drm.h`).
fn ask<const N: usize>(card: &File, number: u64, said: &mut [u32; N]) -> bool {
    let request = 3 << 30 | (size_of_val(said) as u64) << 16 | 0x64 << 8 | number;
    // SAFETY: each call below hands over an array of the call's own size.
    unsafe { libc::ioctl(card.as_raw_fd(), request as libc::Ioctl, said.as_mut_ptr()) == 0 }
}

/// A buffer being drawn in, until it is said to be finished.
struct Busy {
    card: File,
    fd: OwnedFd,
    stride: u32,
    fence: u32,
}

impl Busy {
    fn new() -> Option<Busy> {
        let card = File::options().read(true).write(true).open("/dev/dri/card0").ok()?;
        // Height, width, bits, flags; the handle, the stride, the size.
        let mut made = [SIZE.1 as u32, SIZE.0 as u32, 32, 0, 0, 0, 0, 0];
        if !ask(&card, 0xB2, &mut made) {
            return None;
        }
        let mut held = [made[4], 1, 0, 0];
        if !ask(&card, 0x41, &mut held) {
            return None;
        }
        let mut shared = [made[4], (libc::O_CLOEXEC | libc::O_RDWR) as u32, 0];
        assert!(ask(&card, 0x2D, &mut shared), "the buffer could not be shared");
        // SAFETY: the descriptor is new and ours.
        let fd = unsafe { OwnedFd::from_raw_fd(shared[2] as i32) };
        Some(Busy { card, fd, stride: made[5], fence: held[2] })
    }

    fn finish(&self) {
        let request: u64 = 1 << 30 | 8 << 16 | 0x64 << 8 | 0x42;
        let mut said = [self.fence, 0];
        // SAFETY: the call takes these two numbers.
        let done = unsafe { libc::ioctl(self.card.as_raw_fd(), request as libc::Ioctl, said.as_mut_ptr()) };
        assert_eq!(done, 0, "not finished in time");
    }

    /// Shown by `app` in its window.
    fn show(&self, app: &App) {
        let handle = app.queue.handle();
        let params = app.bind::<ZwpLinuxDmabufV1>(3).create_params(&handle, ());
        params.add(self.fd.as_fd(), 0, 0, self.stride, 0, 0);
        // `AR24`, which is what `wl_shm` calls 0.
        assert_eq!(Format::Argb8888 as u32, 0);
        let buffer: WlBuffer = params.create_immed(SIZE.0, SIZE.1, 0x3432_5241, Flags::empty(), &handle, ());
        app.surface.attach(Some(&buffer), 0, 0);
        app.surface.damage_buffer(0, 0, SIZE.0, SIZE.1);
        app.surface.commit();
    }
}

fn start(test: &str) -> Option<(Bridge, Busy)> {
    let Some(busy) = Busy::new() else {
        eprintln!("skipped: no vgem to draw on");
        return None;
    };
    Some((Bridge::start_on(test, (1920, 1080), true)?, busy))
}

#[test]
fn a_picture_is_shown_once_it_is_drawn() {
    let Some((mut bridge, busy)) = start("drawn") else { return };
    let mut app = App::open(&mut bridge, SIZE, WHITE);
    let mut other = App::open(&mut bridge, SIZE, WHITE);
    let before = bridge.desk.windows[&app.id].frames;
    busy.show(&app);
    app.rest(&mut bridge);

    // Another app goes on meanwhile.
    let others = bridge.desk.windows[&other.id].frames;
    let surface = other.surface.clone();
    other.draw(&surface, SIZE, 0xFF00_0000);
    other.until(&mut bridge, "the other app's frame", |app, bridge| {
        (bridge.desk.windows[&app.id].frames > others).then_some(())
    });
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.windows[&app.id].frames, before, "shown while it was being drawn");

    busy.finish();
    app.until(&mut bridge, "the finished picture", |app, bridge| bridge.desk.windows[&app.id].shared);
}

#[test]
fn what_an_app_shows_next_waits_behind_it() {
    let Some((mut bridge, busy)) = start("next") else { return };
    let mut app = App::open(&mut bridge, SIZE, WHITE);
    let before = bridge.desk.windows[&app.id].frames;
    busy.show(&app);
    let surface = app.surface.clone();
    app.draw(&surface, SIZE, 0xFF00_0000);
    app.rest(&mut bridge);
    assert_eq!(bridge.desk.windows[&app.id].frames, before);

    busy.finish();
    app.until(&mut bridge, "the last picture", |app, bridge| {
        let shown = &bridge.desk.windows[&app.id];
        (shown.frames > before && shown.pixel(5, 5) == 0xFF00_0000).then_some(())
    });
}

#[test]
fn an_app_can_end_while_its_picture_is_drawn() {
    let Some((mut bridge, busy)) = start("ended") else { return };
    let app = App::open(&mut bridge, SIZE, WHITE);
    let id = app.id;
    busy.show(&app);
    app.connection.flush().unwrap();
    drop(app);
    bridge.until("its window closed", |bridge| (!bridge.desk.windows.contains_key(&id)).then_some(()));
    busy.finish();
    App::open(&mut bridge, SIZE, WHITE);
}

//! What an app is told of drags, and one it begins.

use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};

use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::{wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source, wl_surface};
use wayland_client::{delegate_noop, event_created_child, Connection, Dispatch, QueueHandle, WEnum};

use super::{App, Client};

#[derive(Default)]
pub struct Dragged {
    pub offer: Option<wl_data_offer::WlDataOffer>,
    pub types: Vec<String>,
    /// Where it is on this app's window, while it is over it.
    pub at: Option<(f64, f64)>,
    pub dropped: bool,
    pub action: Option<DndAction>,
    serial: u32,
    /// Of what it drags itself: what it gives, whether that was taken, and
    /// how it ended.
    gives: String,
    pub performed: bool,
    pub ended: Option<&'static str>,
}

impl App {
    pub fn device(&self) -> (wl_data_device_manager::WlDataDeviceManager, wl_data_device::WlDataDevice) {
        let manager: wl_data_device_manager::WlDataDeviceManager = self.bind(3);
        let device = manager.get_data_device(self.client.seat.as_ref().unwrap(), &self.queue.handle(), ());
        (manager, device)
    }

    /// Drag what is `kind` and reads `gives`, by the button last pressed.
    pub fn drags(&mut self, kind: &str, gives: &str, icon: Option<&wl_surface::WlSurface>) -> wl_data_source::WlDataSource {
        let (manager, device) = self.device();
        let source = manager.create_data_source(&self.queue.handle(), ());
        source.offer(kind.into());
        source.set_actions(DndAction::Copy | DndAction::Move);
        self.client.drag.gives = gives.into();
        device.start_drag(Some(&source), &self.surface, icon, self.client.serial);
        source
    }

    /// Say that it takes what is over it, as `kind`, rather moved.
    pub fn takes(&self, kind: &str) {
        let offer = self.client.drag.offer.as_ref().unwrap();
        offer.accept(self.client.drag.serial, Some(kind.into()));
        offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Move);
    }

    pub fn refuses(&self) {
        let offer = self.client.drag.offer.as_ref().unwrap();
        offer.accept(self.client.drag.serial, None);
        offer.set_actions(DndAction::empty(), DndAction::empty());
    }

    /// Ask for what was let go over it: what it is read from.
    pub fn receives(&self, kind: &str) -> std::fs::File {
        let mut ends = [0; 2];
        // SAFETY: a plain system call; both ends are new and ours.
        let (read, write) = unsafe {
            libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK);
            (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]))
        };
        self.client.drag.offer.as_ref().unwrap().receive(kind.into(), write.as_fd());
        read.into()
    }
}

/// What has come of `from`, once it is whole.
pub fn whole(from: &mut std::fs::File, text: &mut Vec<u8>) -> Option<String> {
    match from.read_to_end(text) {
        Ok(_) => Some(String::from_utf8_lossy(text).into_owned()),
        Err(_) => None,
    }
}

impl Dispatch<wl_data_device::WlDataDevice, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_device::WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        let drag = &mut client.drag;
        match event {
            wl_data_device::Event::DataOffer { .. } => drag.types.clear(),
            wl_data_device::Event::Enter { serial, x, y, id, .. } => {
                drag.serial = serial;
                drag.at = Some((x, y));
                drag.offer = id;
                drag.dropped = false;
            }
            wl_data_device::Event::Motion { x, y, .. } => drag.at = Some((x, y)),
            wl_data_device::Event::Leave => drag.at = None,
            wl_data_device::Event::Drop => drag.dropped = true,
            _ => {}
        }
    }

    event_created_child!(Client, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_offer::WlDataOffer, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_offer::WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => client.drag.types.push(mime_type),
            wl_data_offer::Event::Action { dnd_action: WEnum::Value(action) } => client.drag.action = Some(action),
            _ => {}
        }
    }
}

impl Dispatch<wl_data_source::WlDataSource, ()> for Client {
    fn event(client: &mut Client, _: &wl_data_source::WlDataSource, event: wl_data_source::Event, _: &(), _: &Connection, _: &QueueHandle<Client>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let _ = std::fs::File::from(fd).write_all(client.drag.gives.as_bytes());
            }
            wl_data_source::Event::Cancelled => client.drag.ended = Some("cancelled"),
            wl_data_source::Event::DndDropPerformed => client.drag.performed = true,
            wl_data_source::Event::DndFinished => client.drag.ended = Some("finished"),
            _ => {}
        }
    }
}

delegate_noop!(Client: ignore wl_data_device_manager::WlDataDeviceManager);

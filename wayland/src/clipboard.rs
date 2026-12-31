//! The clipboard: one for Linux apps, Wayland's and X11's, and the rest of
//! the system, whose own is the display server's.
//!
//! Text copied in an app is read from it at once and put on the display
//! server's clipboard, and offered to the other kind of Linux app. The
//! app is asked for it a step after it says it copied (`copied`), as only
//! then does smithay have the copy down: asked at once, it was the text
//! copied before that came, and for the first none (#170).
//!
//! What the rest of the system copied is offered to Linux apps as one of
//! them is given the keyboard (`take_clipboard`); so is the text of an app
//! that has quit since.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::selection::data_device::{request_data_device_client_selection, set_data_device_selection};
use smithay::wayland::selection::SelectionTarget;

use crate::state::State;

/// The text types copied text goes as, and is asked for as, best first.
const TEXT_TYPES: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT"];

/// The kind of app a copy was made in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    Wayland,
    X11,
}

#[derive(Default)]
pub struct Copies {
    /// The text last on every side's clipboard.
    text: String,
    /// A copy just made, to ask its app for: as which type.
    asked: Option<(From, String)>,
    /// Text arriving from apps, and what has come of it.
    reading: Vec<(From, File, Vec<u8>)>,
    /// The Wayland app whose copy it is, for as long as it is its own.
    owner: Option<ClientId>,
}

/// A pipe whose reading end never waits; the writing end is an app's,
/// which may write more than it holds and expects to wait.
fn pipe() -> Option<(File, OwnedFd)> {
    let mut ends = [0; 2];
    // SAFETY: a plain system call into an array of two.
    if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return None;
    }
    // SAFETY: both ends were just made, and are ours alone.
    let (read, write) = unsafe { (File::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    waits(&read, false);
    Some((read, write))
}

fn waits(file: &File, wait: bool) {
    // SAFETY: plain system calls on a descriptor held open.
    unsafe {
        let flags = libc::fcntl(file.as_raw_fd(), libc::F_GETFL);
        let flags = if wait { flags & !libc::O_NONBLOCK } else { flags | libc::O_NONBLOCK };
        libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags);
    }
}

/// `text` written to an app that pastes, which reads it in its own time:
/// long text is more than a pipe holds, and nothing else waits for it.
pub fn give(text: &str, to: OwnedFd) {
    let mut file = File::from(to);
    let text = text.to_string();
    let _ = std::thread::Builder::new().name("paste".into()).spawn(move || {
        waits(&file, true);
        let _ = file.write_all(text.as_bytes());
    });
}

impl State {
    pub fn copied_text(&self) -> &str {
        &self.copies.text
    }

    /// An app copied something, which it has as `types`: its text, if it
    /// is text, is asked for in the next `read_copies`.
    pub fn copied(&mut self, by: From, types: &[String]) {
        let best = TEXT_TYPES.iter().find(|t| types.iter().any(|m| m == *t));
        self.copies.asked = best.map(|t| (by, t.to_string()));
        if by == From::Wayland {
            let focus = self.keyboard.current_focus();
            self.copies.owner = focus.and_then(|s| s.client()).map(|c| c.id());
        }
    }

    /// X11 apps have nothing to paste, the app whose text it was having
    /// quit, or none of them being there before: the text is offered.
    pub fn x11_copy_gone(&mut self) {
        if !self.copies.text.is_empty() {
            self.x11.offer(text_types());
        }
    }

    /// What the display server's clipboard has, offered to the apps here,
    /// when it is new, or the app that had it has quit.
    pub(crate) fn take_clipboard(&mut self) {
        let text = self.display.clipboard();
        if text.is_empty() {
            return;
        }
        let gone = self.copies.owner.as_ref().is_some_and(|id| {
            self.dh.backend_handle().get_client_credentials(id.clone()).is_err()
        });
        if text == self.copies.text && !gone {
            return;
        }
        self.copies.owner = None;
        self.copies.text = text;
        self.offer_wayland();
        self.x11.offer(text_types());
    }

    fn offer_wayland(&mut self) {
        set_data_device_selection(&self.dh, &self.seat, text_types(), ());
    }

    /// The text of a copy just made, asked for; and of those asked for
    /// before, what has come, and what is whole put on every side's
    /// clipboard.
    pub fn read_copies(&mut self) {
        if let Some((by, mime)) = self.copies.asked.take() {
            if let Some((read, write)) = pipe() {
                let asked = match by {
                    From::Wayland => request_data_device_client_selection::<State>(&self.seat, mime, write).is_ok(),
                    From::X11 => self.x11.ask(mime, write),
                };
                if asked {
                    // Only the last copy is wanted.
                    self.copies.reading.clear();
                    self.copies.reading.push((by, read, Vec::new()));
                }
            }
        }
        let mut whole = Vec::new();
        self.copies.reading.retain_mut(|(by, file, text)| {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match file.read(&mut buf) {
                    Ok(0) => {
                        whole.push((*by, std::mem::take(text)));
                        return false;
                    }
                    Ok(n) => text.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => return false,
                }
            }
        });
        for (by, bytes) in whole {
            if bytes.is_empty() {
                continue;
            }
            self.copies.text = String::from_utf8_lossy(&bytes).into_owned();
            self.display.set_clipboard(&self.copies.text);
            // The app it is from has it to give: the other kind is offered it.
            match by {
                From::Wayland => self.x11.offer(text_types()),
                From::X11 => {
                    self.copies.owner = None;
                    self.offer_wayland();
                }
            }
        }
    }

    pub fn reading_fds(&self) -> Vec<i32> {
        self.copies.reading.iter().map(|(_, f, _)| f.as_raw_fd()).collect()
    }
}

fn text_types() -> Vec<String> {
    TEXT_TYPES.iter().map(|t| t.to_string()).collect()
}

/// The clipboard, not X's other selection (what is marked).
pub fn is_clipboard(target: SelectionTarget) -> bool {
    target == SelectionTarget::Clipboard
}

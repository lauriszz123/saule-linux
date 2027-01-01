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
//! them is given the keyboard, pastes or starts (`take_clipboard`); so is the text
//! of an app that has quit since.
//!
//! Anything else copied, a picture, files, a page's formatting, stays with
//! its app, and is asked of it by whichever Linux app pastes it. The
//! display server's clipboard has text alone: it is emptied by a copy that
//! has none, so that a paste there is not of what was copied before.
//!
//! Files are on it as Files puts them, their paths, a line each, and are
//! offered to Linux apps as files again. A picture is given to the window
//! manager's clipboard history besides (`pictures.rs`), and offered again
//! once it is chosen there.
//!
//! What is marked is a clipboard of its own to Linux apps, pasted with the
//! middle button: theirs alone, Wayland's and X11's.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;

use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::wayland::selection::data_device::{
    clear_data_device_selection, request_data_device_client_selection, set_data_device_selection,
};
use smithay::wayland::selection::primary_selection::{
    request_primary_client_selection, set_primary_selection, PrimarySelectionHandler, PrimarySelectionState,
};
use smithay::wayland::selection::{ext_data_control, wlr_data_control, SelectionTarget};
use smithay::{delegate_data_control, delegate_ext_data_control, delegate_primary_selection};

use crate::documents::{self, Given};
use crate::drag::{links_to, paths_in, LIST};
use crate::pictures::{Pictures, LARGEST};
use crate::state::State;

/// The text types copied text goes as, and is asked for as, best first.
const TEXT_TYPES: [&str; 4] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "TEXT"];

/// What file managers offer files as beside `LIST`.
const FILES: &str = "x-special/gnome-copied-files";
const PICTURE: &str = "image/png";
/// What marks a password, in the apps that keep them.
const SECRET: &str = "x-kde-passwordManagerHint";

/// What apps reach the clipboard by besides `wl_data_device`: what is
/// marked, and for programs with no window (`wl-copy`, which an editor in
/// Terminal copies with, and would open a window to do so) the whole of it.
pub struct Ways {
    primary: PrimarySelectionState,
    wlr: wlr_data_control::DataControlState,
    ext: ext_data_control::DataControlState,
}

impl Ways {
    pub fn new(dh: &DisplayHandle) -> Ways {
        let primary = PrimarySelectionState::new::<State>(dh);
        let wlr = wlr_data_control::DataControlState::new::<State, _>(dh, Some(&primary), |_| true);
        let ext = ext_data_control::DataControlState::new::<State, _>(dh, Some(&primary), |_| true);
        Ways { primary, wlr, ext }
    }
}

/// More than this in a text, and it is taken for no list of files: each
/// is looked for.
const MOST_FILES: usize = 1000;

/// The kind of app a copy was made in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum From {
    Wayland,
    X11,
}

/// What a copy is asked of its app as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Text,
    Files,
    Picture,
}

#[derive(Default)]
pub struct Copies {
    /// The text last on every side's clipboard.
    text: String,
    /// A copy just made, to ask its app for: as which type.
    asked: Option<(From, What, String)>,
    /// Everything the copy is had as, offered with its text.
    types: Vec<String>,
    /// What is arriving from an app, and what has come of it.
    reading: Option<(From, What, File, Vec<u8>)>,
    /// The kind of app that has what was copied last.
    by: Option<From>,
    /// The Wayland app whose copy it is, for as long as it is its own.
    owner: Option<ClientId>,
    /// The pictures copied, and the one chosen in the history.
    pictures: Pictures,
    chosen: Option<PathBuf>,
}

impl Copies {
    fn best(&self) -> Option<String> {
        TEXT_TYPES.iter().find(|t| self.has(t)).map(|t| t.to_string())
    }

    fn has(&self, kind: &str) -> bool {
        self.types.iter().any(|t| t == kind)
    }
}

/// A pipe whose reading end never waits; the writing end is an app's,
/// which may write more than it holds and expects to wait.
pub fn pipe() -> Option<(File, OwnedFd)> {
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

pub fn waits(file: &File, wait: bool) {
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
    let text = text.to_string();
    given(to, move |file| file.write_all(text.as_bytes()));
}

/// What `write` writes to an app that pastes, on a thread of its own.
pub(crate) fn given(to: OwnedFd, write: impl FnOnce(&mut File) -> std::io::Result<()> + Send + 'static) {
    let mut file = File::from(to);
    let _ = std::thread::Builder::new().name("paste".into()).spawn(move || {
        waits(&file, true);
        let _ = write(&mut file);
    });
}

/// The files `text` is the paths of, a line each, as Files copies them:
/// none where any line is not that of one there.
fn files_in(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().take(MOST_FILES + 1).collect();
    let there = |line: &&str| line.starts_with('/') && std::fs::symlink_metadata(line).is_ok();
    if lines.len() > MOST_FILES || !lines.iter().all(there) {
        return Vec::new();
    }
    lines.into_iter().map(String::from).collect()
}

/// The links of `paths` as file managers have what was copied.
fn copied_links(paths: &[String]) -> String {
    format!("copy\n{}", links_to(paths).trim_end().replace('\r', ""))
}

impl State {
    /// An app copied something, which it has as `types`: its text, if it
    /// is text, is asked for in the next `read_copies`.
    pub fn copied(&mut self, by: From, types: &[String]) {
        self.copies.types = types.to_vec();
        self.copies.chosen = None;
        let best = self.copies.best();
        self.copies.asked = if self.copies.has(LIST) {
            Some((by, What::Files, LIST.into()))
        } else if let Some(text) = best.clone() {
            Some((by, What::Text, text))
        } else {
            Some((by, What::Picture, PICTURE.into())).filter(|_| self.copies.has(PICTURE))
        };
        self.copies.by = Some(by);
        self.copies.owner = None;
        if by == From::Wayland {
            let focus = self.keyboard.current_focus();
            self.copies.owner = focus.and_then(|s| s.client()).map(|c| c.id());
        }
        // Nothing to wait for: a picture, files.
        if best.is_none() && !types.is_empty() {
            self.copies.reading = None;
            self.copies.text.clear();
            self.display.set_clipboard("");
            self.offer_from(by);
        }
    }

    /// What an app of the kind `by` copied, offered to the other kind.
    fn offer_from(&mut self, by: From) {
        let mut types = self.copies.types.clone();
        if !self.copies.text.is_empty() {
            types.retain(|t| !TEXT_TYPES.contains(&t.as_str()));
            types.splice(0..0, text_types());
        }
        match by {
            From::Wayland => self.x11.offer(SelectionTarget::Clipboard, types),
            From::X11 => set_data_device_selection(&self.dh, &self.seat, types, ()),
        }
    }

    /// An app marked something, which it has as `types`: offered to the
    /// other kind.
    pub fn marked(&mut self, by: From, types: Vec<String>) {
        match by {
            From::Wayland => self.x11.offer(SelectionTarget::Primary, types),
            From::X11 => set_primary_selection(&self.dh, &self.seat, types, ()),
        }
    }

    /// An app of the kind `to` pastes: given the text there is, and
    /// anything else as `mime` by the app that has it.
    pub fn paste(&mut self, to: From, target: SelectionTarget, mime: String, fd: OwnedFd) {
        let whole = is_clipboard(target);
        if whole && !self.copies.text.is_empty() && TEXT_TYPES.contains(&mime.as_str()) {
            return give(&self.copies.text, fd);
        }
        // Of no app here: Files' own, or a picture from the history.
        if whole && self.copies.by.is_none() {
            let files = files_in(&self.copies.text);
            let app = self.windows.iter().find(|w| w.focused).and_then(|w| crate::apps::flatpak_of(w.pid?));
            let give = |written: fn(&[String]) -> String, fd| match app {
                Some(app) => documents::give(&Given::pasted(), app, files, written, fd),
                None => give(&written(&files), fd),
            };
            match (mime.as_str(), self.copies.chosen.clone()) {
                (LIST, _) => return give(links_to, fd),
                (FILES, _) => return give(copied_links, fd),
                (PICTURE, Some(path)) => {
                    return given(fd, move |to| std::io::copy(&mut File::open(path)?, to).map(|_| ()));
                }
                _ => return,
            }
        }
        // Smithay's pipe does not wait, and an app that writes to it plainly
        // is cut off where it is full.
        let fd = File::from(fd);
        waits(&fd, true);
        let fd = OwnedFd::from(fd);
        // One that has quit gives nothing, and the paste ends as `fd` closes.
        match to {
            From::Wayland => crate::x11::fetch(target, mime, fd),
            From::X11 if whole => {
                let _ = request_data_device_client_selection::<State>(&self.seat, mime, fd);
            }
            From::X11 => {
                let _ = request_primary_client_selection::<State>(&self.seat, mime, fd);
            }
        }
    }

    /// X11 apps have nothing to paste, the app whose text it was having
    /// quit, or none of them being there before: the text is offered.
    pub fn x11_copy_gone(&mut self) {
        if !self.copies.text.is_empty() {
            self.x11.offer(SelectionTarget::Clipboard, text_types());
        } else if self.copies.by == Some(From::X11) {
            self.copies.by = None;
            clear_data_device_selection(&self.dh, &self.seat);
        }
    }

    /// What the display server's clipboard has, offered to the apps here,
    /// when it is new, or the app that had it has quit.
    pub(crate) fn take_clipboard(&mut self) {
        // An app here has just copied, and that is still coming.
        if self.copies.asked.is_some() || self.copies.reading.is_some() {
            return;
        }
        let text = self.display.clipboard();
        if text.is_empty() {
            return self.take_chosen();
        }
        let gone = self.copies.owner.as_ref().is_some_and(|id| {
            self.dh.backend_handle().get_client_credentials(id.clone()).is_err()
        });
        if text == self.copies.text && !gone {
            return;
        }
        self.copies.owner = None;
        self.copies.by = None;
        self.copies.chosen = None;
        let mut types = text_types();
        if !files_in(&text).is_empty() {
            types.extend([LIST, FILES].map(String::from));
        }
        self.copies.text = text;
        set_data_device_selection(&self.dh, &self.seat, types.clone(), ());
        self.x11.offer(SelectionTarget::Clipboard, types);
    }

    /// A picture chosen in the clipboard history, offered to the apps here:
    /// asked for only where one was copied at all.
    fn take_chosen(&mut self) {
        if !self.copies.pictures.any() {
            return;
        }
        let chosen = self.display.copy_chosen().filter(|path| self.copies.pictures.has(path));
        if chosen.is_none() || chosen == self.copies.chosen {
            return;
        }
        self.copies.owner = None;
        self.copies.by = None;
        self.copies.text.clear();
        self.copies.chosen = chosen;
        set_data_device_selection(&self.dh, &self.seat, vec![PICTURE.into()], ());
        self.x11.offer(SelectionTarget::Clipboard, vec![PICTURE.into()]);
    }

    /// A copy just made, asked of its app; and what has come of the one
    /// asked for before, once it is whole.
    pub fn read_copies(&mut self) {
        if let Some((by, what, mime)) = self.copies.asked.take() {
            // Only the last copy is wanted.
            if let Some(read) = self.ask_for(by, mime) {
                self.copies.reading = Some((by, what, read, Vec::new()));
            }
        }
        let Some((by, what, file, came)) = self.copies.reading.as_mut() else {
            return;
        };
        let (by, what) = (*by, *what);
        let mut buf = [0u8; 16 * 1024];
        let whole = loop {
            match file.read(&mut buf) {
                Ok(0) => break Some(std::mem::take(came)),
                // More than is kept of a picture.
                Ok(_) if what == What::Picture && came.len() > LARGEST => break None,
                Ok(n) => came.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => break None,
            }
        };
        self.copies.reading = None;
        if let Some(whole) = whole {
            self.has_copied(by, what, whole);
        }
    }

    fn ask_for(&mut self, by: From, mime: String) -> Option<File> {
        let (read, write) = pipe()?;
        match by {
            From::Wayland => request_data_device_client_selection::<State>(&self.seat, mime, write).ok()?,
            From::X11 => crate::x11::fetch(SelectionTarget::Clipboard, mime, write),
        }
        Some(read)
    }

    /// All of a copy has come, asked for as `what`.
    fn has_copied(&mut self, by: From, what: What, bytes: Vec<u8>) {
        let app = self.keyboard.current_focus().and_then(|s| self.window_of(&s));
        let app = app.and_then(|at| self.windows[at].app.clone()).map(|(_, name)| name).unwrap_or_default();
        let text = match what {
            What::Picture => {
                if let Some(path) = self.copies.pictures.keep(&bytes) {
                    self.display.copied("picture", &path.to_string_lossy(), "", &app);
                }
                return;
            }
            What::Files => {
                let paths = paths_in(&String::from_utf8_lossy(&bytes)).join("\n");
                if paths.is_empty() {
                    // Links of no files here: the text there is with them.
                    self.copies.asked = self.copies.best().map(|t| (by, What::Text, t));
                    crate::wake::MAIN.ring();
                    return;
                }
                self.display.copied("files", "", &paths, &app);
                paths
            }
            What::Text => String::from_utf8_lossy(&bytes).into_owned(),
        };
        // An app that has no text after all may have the rest.
        if text.is_empty() && self.copies.types.iter().all(|t| TEXT_TYPES.contains(&t.as_str())) {
            return;
        }
        if self.copies.has(SECRET) {
            self.display.copied_secret(&text);
        }
        self.copies.text = text;
        self.display.set_clipboard(&self.copies.text);
        // The app it is from has it to give: the other kind is offered it.
        self.offer_from(by);
    }

    pub fn reading_fds(&self) -> Vec<i32> {
        self.copies.reading.iter().map(|(_, _, file, _)| file.as_raw_fd()).collect()
    }
}

fn text_types() -> Vec<String> {
    TEXT_TYPES.iter().map(|t| t.to_string()).collect()
}

impl PrimarySelectionHandler for State {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.copying.primary
    }
}

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &wlr_data_control::DataControlState {
        &self.copying.wlr
    }
}

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &ext_data_control::DataControlState {
        &self.copying.ext
    }
}

delegate_primary_selection!(State);
delegate_data_control!(State);
delegate_ext_data_control!(State);

/// The clipboard, not X's other selection (what is marked).
pub fn is_clipboard(target: SelectionTarget) -> bool {
    target == SelectionTarget::Clipboard
}

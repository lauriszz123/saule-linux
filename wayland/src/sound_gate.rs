//! Between each app and the sound server (`pulse.rs`): what an app plays
//! goes on as it is, and what it would record is silence until it may use
//! the microphone.
//!
//! PulseAudio lets everyone of the person's account record, and believes
//! what an app calls itself. So no app reaches the server: it connects
//! here, the kernel says which process that is, and its group which app
//! (`apart.rs`).
//!
//! An app that starts to record is asked about there and then, by the
//! window manager (`mayUse`), and does not wait for the answer: the sound
//! library gives up on a server that says nothing for half a minute. Its
//! recording runs, silent, and has sound in it from the moment it is
//! allowed; turned off in Settings meanwhile, it is silent again. An app
//! that was refused before is told so as it tries.
//!
//! Recording what other apps play (a sink's monitor) is the same to the
//! server, and is asked about in the same way.
//!
//! The protocol is packets of five numbers (the length, the stream, two
//! for an offset, flags) and that many bytes: of stream `ALL_ONES` a
//! command, else sound. The server has sound for an app only where it
//! records. Sound in shared memory would pass by here unseen, and is off
//! (`pulse::arguments`).

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::Duration;

use saule_ipc::{CallError, ConnId, Handler, Looper, Wire, ROOT};

const HEADER: usize = 20;
const ALL_ONES: u32 = u32::MAX;
/// A command longer than this is no app's.
const LONGEST: usize = 1 << 20;
/// What waits for a reader who does not read, before the writer waits too.
const FULL: usize = 256 << 10;
/// The protocol's numbers, which are the same in every version of it.
const CREATE_RECORD_STREAM: u32 = 5;
const ERROR: u32 = 0;
const ACCESS_DENIED: u32 = 1;

/// How long a recording waits to hear of an answer given before.
const KNOWN: Duration = Duration::from_millis(400);
const ASKS: Duration = Duration::from_millis(400);

/// Whether an app may use the microphone, as last heard.
pub struct Leave {
    yes: AtomicBool,
    /// Whether the window manager has said anything, and that it is no.
    heard: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Leave {
    pub fn new(yes: bool) -> Arc<Leave> {
        Arc::new(Leave { yes: AtomicBool::new(yes), heard: Mutex::new((yes, false)), changed: Condvar::new() })
    }

    pub fn is(&self, yes: bool, no: bool) {
        self.yes.store(yes, Ordering::Relaxed);
        *self.heard.lock().unwrap_or_else(PoisonError::into_inner) = (true, no);
        self.changed.notify_all();
    }

    /// Whether it was refused, waiting a moment to hear.
    fn refused(&self) -> bool {
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        self.changed.wait_timeout_while(heard, KNOWN, |heard| !heard.0).unwrap_or_else(PoisonError::into_inner).0 .1
    }
}

/// What an app says to the server, looked through.
struct ToServer {
    held: Vec<u8>,
    /// Bytes of sound still to go on.
    sound: usize,
}

/// What comes of a command.
#[derive(Debug, PartialEq)]
enum Heard {
    Nothing,
    /// The app records, by the packet with this tag.
    Records(u32),
}

fn number(bytes: &[u8], at: usize) -> u32 {
    bytes.get(at..at + 4).map_or(0, |four| u32::from_be_bytes([four[0], four[1], four[2], four[3]]))
}

impl ToServer {
    fn new() -> ToServer {
        ToServer { held: Vec::new(), sound: 0 }
    }

    /// Take in `bytes`, and give what goes on to `out`; `records` is asked,
    /// with the packet's tag, whether a recording may be begun.
    fn take(&mut self, mut bytes: &[u8], out: &mut Vec<u8>, mut records: impl FnMut(u32) -> bool) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.sound > 0 {
                let now = self.sound.min(bytes.len());
                out.extend_from_slice(&bytes[..now]);
                self.sound -= now;
                bytes = &bytes[now..];
                continue;
            }
            let whole = if self.held.len() < HEADER { HEADER } else { HEADER + number(&self.held, 0) as usize };
            let now = (whole - self.held.len()).min(bytes.len());
            self.held.extend_from_slice(&bytes[..now]);
            bytes = &bytes[now..];
            if self.held.len() < HEADER {
                continue;
            }
            let length = number(&self.held, 0) as usize;
            if number(&self.held, 4) != ALL_ONES {
                out.append(&mut self.held);
                self.sound = length;
                continue;
            }
            if length > LONGEST {
                return Err(io::Error::other("a command too long"));
            }
            if self.held.len() < HEADER + length {
                continue;
            }
            let on = match heard(&self.held[HEADER..]) {
                Heard::Records(tag) => records(tag),
                Heard::Nothing => true,
            };
            if on {
                out.append(&mut self.held);
            }
            self.held.clear();
        }
        Ok(())
    }
}

/// A command: its number and its tag, each after an `L`.
fn heard(command: &[u8]) -> Heard {
    match command {
        [b'L', _, _, _, _, b'L', _, _, _, _, ..] if number(command, 1) == CREATE_RECORD_STREAM => Heard::Records(number(command, 6)),
        // Nothing of a recording's is written in another way: one that is
        // not read here is not read by the server.
        _ => Heard::Nothing,
    }
}

/// The server's answer to command `tag`: access denied.
fn denied(tag: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for number in [15, ALL_ONES, 0, 0, 0] {
        out.extend_from_slice(&number.to_be_bytes());
    }
    for number in [ERROR, tag, ACCESS_DENIED] {
        out.push(b'L');
        out.extend_from_slice(&number.to_be_bytes());
    }
    out
}

/// What the server says to an app.
struct ToApp {
    header: Vec<u8>,
    left: usize,
    sound: bool,
}

impl ToApp {
    fn new() -> ToApp {
        ToApp { header: Vec::new(), left: 0, sound: false }
    }

    /// Whether the next byte begins a packet.
    fn between(&self) -> bool {
        self.left == 0 && self.header.is_empty()
    }

    /// Take in `bytes`, and give them to `out`, sound as silence where
    /// `silent`.
    fn take(&mut self, mut bytes: &[u8], out: &mut Vec<u8>, silent: bool) {
        while !bytes.is_empty() {
            if self.left > 0 {
                let now = self.left.min(bytes.len());
                if self.sound && silent {
                    out.resize(out.len() + now, 0);
                } else {
                    out.extend_from_slice(&bytes[..now]);
                }
                self.left -= now;
                bytes = &bytes[now..];
                continue;
            }
            let now = (HEADER - self.header.len()).min(bytes.len());
            self.header.extend_from_slice(&bytes[..now]);
            bytes = &bytes[now..];
            if self.header.len() == HEADER {
                self.left = number(&self.header, 0) as usize;
                self.sound = number(&self.header, 4) != ALL_ONES;
                out.append(&mut self.header);
            }
        }
    }
}

/// Carry an app's words and sound to the server and back until either ends.
/// `asks` is called as it first records, to have `leave` kept up.
pub fn carry(app: UnixStream, server: UnixStream, leave: &Arc<Leave>, mut asks: impl FnMut(&Arc<Leave>)) -> io::Result<()> {
    app.set_nonblocking(true)?;
    server.set_nonblocking(true)?;
    let (mut from_app, mut from_server) = (ToServer::new(), ToApp::new());
    let (mut to_server, mut to_app) = (Vec::new(), Vec::new());
    // Ours to the app, put between two packets of the server's.
    let mut refusals: Vec<u8> = Vec::new();
    let mut buffer = vec![0u8; 32 << 10];
    loop {
        let wants = |reads: bool, writes: bool| if reads { libc::POLLIN } else { 0 } | if writes { libc::POLLOUT } else { 0 };
        let mut ready = [
            libc::pollfd { fd: app.as_raw_fd(), events: wants(to_server.len() < FULL, !to_app.is_empty()), revents: 0 },
            libc::pollfd { fd: server.as_raw_fd(), events: wants(to_app.len() < FULL, !to_server.is_empty()), revents: 0 },
        ];
        // SAFETY: two pollfds of descriptors that are open here.
        if unsafe { libc::poll(ready.as_mut_ptr(), 2, -1) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        let may_read = |fd: &libc::pollfd| fd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0;
        if may_read(&ready[0]) {
            match some(&app, &mut buffer)? {
                Some(0) => return finish(&server, &to_server),
                Some(read) => from_app.take(&buffer[..read], &mut to_server, |tag| {
                    asks(leave);
                    let refused = leave.refused();
                    if refused {
                        refusals.extend(denied(tag));
                    }
                    !refused
                })?,
                None => {}
            }
        }
        if may_read(&ready[1]) {
            match some(&server, &mut buffer)? {
                Some(0) => return finish(&app, &to_app),
                Some(read) => from_server.take(&buffer[..read], &mut to_app, !leave.yes.load(Ordering::Relaxed)),
                None => {}
            }
        }
        if from_server.between() {
            to_app.append(&mut refusals);
        }
        send(&server, &mut to_server)?;
        send(&app, &mut to_app)?;
    }
}

/// What there is to read: none for nothing yet, 0 for the end.
fn some(mut from: &UnixStream, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    match from.read(buffer) {
        Ok(read) => Ok(Some(read)),
        Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => Ok(None),
        Err(error) => Err(error),
    }
}

fn send(mut to: &UnixStream, bytes: &mut Vec<u8>) -> io::Result<()> {
    while !bytes.is_empty() {
        match to.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(sent) => drop(bytes.drain(..sent)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The last words, to one still there.
fn finish(mut to: &UnixStream, bytes: &[u8]) -> io::Result<()> {
    to.set_nonblocking(false)?;
    to.set_write_timeout(Some(Duration::from_secs(2)))?;
    to.write_all(bytes)
}

/// Serve an app that connected: `place` is the server's socket.
pub fn serve(app: UnixStream, place: Arc<OwnedFd>) {
    let served = std::thread::Builder::new().name("sound app".into()).stack_size(128 << 10).spawn(move || {
        let server = match UnixStream::connect(format!("/proc/self/fd/{}", place.as_raw_fd())) {
            Ok(server) => server,
            Err(error) => {
                eprintln!("saule-wayland: an app has no sound: {error}");
                return;
            }
        };
        let who = crate::apart::peer(app.as_raw_fd()).map_or(crate::apart::Who::Nobody, |app| crate::apart::who(&app));
        let (leave, id) = match who {
            crate::apart::Who::Free => (Leave::new(true), None),
            crate::apart::Who::App(id) => (Leave::new(false), Some(id)),
            crate::apart::Who::Nobody => (Leave::new(false), None),
        };
        if id.is_none() && !leave.yes.load(Ordering::Relaxed) {
            leave.is(false, true);
        }
        let asking = Arc::new(AtomicBool::new(false));
        // Ended by the app's end, or the server's: nothing to say of it.
        let _ = carry(app, server, &leave, |leave| {
            let Some(id) = &id else {
                return;
            };
            if !asking.swap(true, Ordering::Relaxed) {
                // Heard anew: it may have been answered since.
                *leave.heard.lock().unwrap_or_else(PoisonError::into_inner) = (false, false);
                ask(id.clone(), Arc::downgrade(leave), asking.clone());
            }
        });
    });
    if let Err(error) = served {
        eprintln!("saule-wayland: an app has no sound: {error}");
    }
}

/// Have the window manager ask about `id`, and keep `leave` as it says for
/// as long as the app is connected. Over where it was refused before, or the
/// question is put away: the app's next recording asks again.
fn ask(id: String, leave: Weak<Leave>, asking: Arc<AtomicBool>) {
    let ended = asking.clone();
    let asked = std::thread::Builder::new().name("sound asks".into()).stack_size(128 << 10).spawn(move || {
        let (mut first, mut runs) = (true, false);
        let mut looper = Looper::new();
        while let Some(leave) = leave.upgrade() {
            let said = may_use(&mut looper, &id, "microphone", first);
            first = false;
            leave.is(said == "yes", said == "no");
            drop(leave);
            match said.as_str() {
                "yes" | "asked" => runs = true,
                // A recording that runs on, silent, may be allowed again.
                "no" if runs => std::thread::sleep(ASKS),
                _ => break,
            }
            std::thread::sleep(ASKS);
        }
        asking.store(false, Ordering::Relaxed);
    });
    if asked.is_err() {
        ended.store(false, Ordering::Relaxed);
    }
}

struct Nobody;

impl Handler for Nobody {
    fn call(&mut self, _: &mut Looper, _: ConnId, _: u64, _: &str, _: Vec<Wire>) -> Result<Vec<Wire>, String> {
        Ok(Vec::new())
    }
}

/// "yes", "no", "asked" while the question is on the screen, or "" where it
/// was put away or nobody can ask. A window manager that says nothing for a
/// while is waited for: its question is on the screen once it goes on.
pub fn may_use(looper: &mut Looper, id: &str, what: &str, first: bool) -> String {
    let asked = |looper: &mut Looper| -> Result<Vec<Wire>, CallError> {
        let Ok(wm) = looper.connect("saule.wm") else {
            return Ok(Vec::new());
        };
        let call = looper.call_async(wm, ROOT, "mayUse", vec![Wire::Str(id.into()), Wire::Str(what.into()), Wire::Bool(first)]);
        let said = call.and_then(|call| loop {
            if let Some(said) = looper.try_reply(call) {
                break said;
            }
            if looper.dispatch(&mut Nobody, None).is_err() {
                break Ok(Vec::new());
            }
        });
        looper.close(wm);
        said
    };
    match asked(looper).ok().and_then(|said| said.into_iter().next()) {
        Some(Wire::Str(word)) => word,
        _ => String::new(),
    }
}

#[cfg(test)]
#[path = "sound_gate_tests.rs"]
mod tests;

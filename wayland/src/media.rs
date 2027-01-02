//! What Linux apps are playing, for the window manager's Now Playing: the
//! MPRIS players on the apps' session bus (`org.mpris.MediaPlayer2.*`,
//! which VLC, mpv with its plugin, Spotify, Firefox and Chromium are),
//! and the buttons sent back to them.
//!
//! A thread (`watch`) asks the bus to say when a player comes, goes or
//! changes (signals: nothing is asked while nothing plays), and writes
//! the players to `NOW_PLAYING`, a line each:
//!
//!   BUS<tab>APP<tab>STATE<tab>TITLE<tab>ARTIST<tab>PREVIOUS<tab>NEXT
//!
//! STATE is "playing", "paused" or "stopped"; PREVIOUS and NEXT are "1"
//! where the player has one. The window manager, which runs as another
//! account, reads it there, and sends a button through init
//! (`saule-wayland --media BUS BUTTON`, `send`).
//!
//! The bus is spoken to directly (D-Bus's wire format, little-endian),
//! with no library: the few calls needed are a small part of it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

use crate::apart::{Held, Process};

/// Where the players are written, for the window manager to read.
pub const NOW_PLAYING: &str = "/tmp/saule-now-playing";

/// The bus itself, which answers for who is on it.
const BUS: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

const PLAYERS: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// A value read off the bus.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    List(Vec<Value>),
    Dict(Vec<(Value, Value)>),
}

impl Value {
    pub fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// A message read off the bus: its kind (1 call, 2 reply, 3 error, 4
/// signal), the call it answers, and what it carries.
pub struct Message {
    pub kind: u8,
    /// What a call is of, and which of its interfaces ("" where not said).
    pub path: String,
    pub iface: String,
    pub member: String,
    pub sender: String,
    pub body: Vec<Value>,
    serial: u32,
    /// Which of the calls made (`Bus::ask`) it answers.
    pub reply_to: u32,
    /// The open file an answer came with, its first.
    file: Option<OwnedFd>,
}

/// How long a service handed files may take.
const ANSWERS: std::time::Duration = std::time::Duration::from_secs(3);

/// A connection to the session bus.
pub struct Bus {
    stream: UnixStream,
    serial: u32,
    /// Whether a signal came while waiting for an answer.
    pub stirred: bool,
    /// Calls that came while waiting for one, for `read` to give next.
    kept: std::collections::VecDeque<Message>,
    /// What this connection is called on the bus (":1.7").
    name: String,
    /// Whether this bus gives the process itself with its number
    /// (`process_of`): none until it was asked.
    holds: Option<bool>,
}

impl std::os::fd::AsRawFd for Bus {
    fn as_raw_fd(&self) -> i32 {
        self.stream.as_raw_fd()
    }
}

impl Bus {
    /// The session bus in `DBUS_SESSION_BUS_ADDRESS` (`unix:path=…`).
    pub fn session() -> Result<Bus, String> {
        Bus::connected(false)
    }

    /// The same, for calls that hand over open files (`call_with`), none of
    /// which is waited for longer than `ANSWERS`.
    pub fn with_files() -> Result<Bus, String> {
        let bus = Bus::connected(true)?;
        bus.stream.set_read_timeout(Some(ANSWERS)).map_err(|e| e.to_string())?;
        Ok(bus)
    }

    fn connected(files: bool) -> Result<Bus, String> {
        // Where the bridge starts it (`session_bus`), for a program started
        // without being told.
        let address = std::env::var("DBUS_SESSION_BUS_ADDRESS")
            .ok()
            .or_else(|| {
                let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
                Some(format!("unix:path={runtime}/bus"))
            })
            .ok_or_else(|| "no session bus".to_string())?;
        let path = address
            .split(',')
            .find_map(|part| part.strip_prefix("unix:path="))
            .ok_or_else(|| format!("a bus address not understood: {address}"))?;
        Bus::at(path, files)
    }

    fn at(path: &str, files: bool) -> Result<Bus, String> {
        let mut stream = UnixStream::connect(path).map_err(|e| format!("the session bus: {e}"))?;
        // Who this is, as the kernel says of the socket.
        let uid = unsafe { libc::getuid() }.to_string();
        let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        stream
            .write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())
            .map_err(|e| e.to_string())?;
        let line = read_line(&mut stream)?;
        if !line.starts_with("OK") {
            return Err(format!("the session bus refused: {line}"));
        }
        if files {
            stream.write_all(b"NEGOTIATE_UNIX_FD\r\n").map_err(|e| e.to_string())?;
            let line = read_line(&mut stream)?;
            if !line.starts_with("AGREE") {
                return Err(format!("the session bus carries no files: {line}"));
            }
        }
        stream.write_all(b"BEGIN\r\n").map_err(|e| e.to_string())?;
        let mut bus = Bus { stream, serial: 0, stirred: false, kept: Default::default(), name: String::new(), holds: None };
        let said = bus.call(BUS, BUS_PATH, BUS, "Hello", &[])?;
        bus.name = said.first().and_then(Value::str).unwrap_or_default().to_string();
        Ok(bus)
    }

    /// The bus that is started just before: it may take a moment. It may give
    /// files (`process_of`).
    pub fn soon() -> Result<Bus, String> {
        let mut bus = Bus::connected(true);
        for _ in 0..20 {
            if bus.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
            bus = Bus::connected(true);
        }
        bus
    }

    /// Be called by `name`, where nobody is.
    pub fn own(&mut self, name: &str) -> Result<(), String> {
        const ALONE: u32 = 4;
        let mut body = Vec::new();
        put_str(&mut body, name);
        pad(&mut body, 4);
        body.extend_from_slice(&ALONE.to_le_bytes());
        let bus = "org.freedesktop.DBus";
        let serial = self.write(1, Some(bus), "/org/freedesktop/DBus", bus, "RequestName", "su", &body)?;
        match self.answer("RequestName", serial)?.first() {
            Some(Value::Int(1)) => Ok(()),
            _ => Err(format!("{name} is another's")),
        }
    }

    /// Be called by `name` no longer.
    pub fn disown(&mut self, name: &str) -> Result<(), String> {
        let bus = "org.freedesktop.DBus";
        self.call(bus, "/org/freedesktop/DBus", bus, "ReleaseName", &[name]).map(|_| ())
    }

    /// Answer the call `to` with `body`, of the types `signature` says.
    pub fn reply(&mut self, to: &Message, signature: &str, body: &[u8]) -> Result<(), String> {
        self.put(2, &[(6, b's', &to.sender)], Some(to.serial), signature, body).map(|_| ())
    }

    /// Answer the call `to` with an error.
    pub fn refuse(&mut self, to: &Message, error: &str) -> Result<(), String> {
        self.put(3, &[(4, b's', error), (6, b's', &to.sender)], Some(to.serial), "", &[]).map(|_| ())
    }

    /// Call `member` with string arguments, and wait for its answer.
    pub fn call(&mut self, to: &str, path: &str, iface: &str, member: &str, args: &[&str]) -> Result<Vec<Value>, String> {
        let serial = self.send(to, path, iface, member, args)?;
        self.answer(member, serial)
    }

    /// The answer to the call `serial`, waited for.
    fn answer(&mut self, member: &str, serial: u32) -> Result<Vec<Value>, String> {
        self.answer_whole(member, serial).map(|message| message.body)
    }

    fn answer_whole(&mut self, member: &str, serial: u32) -> Result<Message, String> {
        loop {
            let message = self.receive()?;
            match message.kind {
                1 => self.kept.push_back(message),
                2 if message.reply_to == serial => return Ok(message),
                3 if message.reply_to == serial => {
                    let why = message.body.first().and_then(Value::str).unwrap_or("").to_string();
                    return Err(format!("{member}: {why}"));
                }
                4 => self.stirred = true,
                _ => {}
            }
        }
    }

    /// Call `member` with `with`, whose files (`h`) are `files`, and wait for
    /// its answer: of a bus `with_files`.
    pub fn call_with(
        &mut self,
        to: &str,
        path: &str,
        iface: &str,
        member: &str,
        with: &crate::body::Body,
        files: &[i32],
    ) -> Result<Vec<Value>, String> {
        let about = [(1, b'o', path), (2, b's', iface), (3, b's', member), (6, b's', to)];
        let serial = self.put_with(1, &about, None, &with.signature, &with.bytes, files)?;
        self.answer(member, serial)
    }

    /// The process of `sender` on the bus: whose app it is, its group says
    /// (`apart::of`). The bus took hold of it as it connected, and gives it
    /// with its number (dbus 1.16); one that gives none of this program
    /// itself has none to give.
    pub fn process_of(&mut self, sender: &str) -> Option<Process> {
        if self.holds.is_none() {
            let name = self.name.clone();
            let holds = self.credentials(&name).is_some_and(|process| matches!(process.held, Held::Itself(_)));
            if !holds {
                eprintln!("saule-wayland: the session bus gives no processes, only their numbers");
            }
            self.holds = Some(holds);
        }
        let mut process = self.credentials(sender)?;
        if self.holds == Some(true) && matches!(process.held, Held::Number) {
            process.held = Held::Ended;
        }
        Some(process)
    }

    fn credentials(&mut self, name: &str) -> Option<Process> {
        let serial = self.send(BUS, BUS_PATH, BUS, "GetConnectionCredentials", &[name]).ok()?;
        let said = self.answer_whole("GetConnectionCredentials", serial).ok()?;
        let Some(Value::Dict(about)) = said.body.first() else {
            return None;
        };
        let number = |wanted: &str| {
            about.iter().find_map(|(name, value)| match value {
                Value::Int(number) if name.str() == Some(wanted) => Some(*number),
                _ => None,
            })
        };
        let pid = number("ProcessID").and_then(|pid| i32::try_from(pid).ok()).filter(|pid| *pid > 0)?;
        let uid = number("UnixUserID").and_then(|uid| u32::try_from(uid).ok())?;
        let held = match said.file {
            Some(file) if number("ProcessFD") == Some(0) => Held::Itself(file),
            _ => Held::Number,
        };
        Some(Process { pid, uid, held })
    }

    /// Call `member` with bytes (`ay`), and wait until it is done.
    pub fn call_bytes(&mut self, to: &str, path: &str, iface: &str, member: &str, bytes: &[u8]) -> Result<(), String> {
        let mut body = (bytes.len() as u32).to_le_bytes().to_vec();
        body.extend_from_slice(bytes);
        let serial = self.write(1, Some(to), path, iface, member, "ay", &body)?;
        self.answer(member, serial).map(|_| ())
    }

    /// Say that the desktop's colours are `scheme`'s, as KDE's settings
    /// portal does: Qt 6's apps read them again.
    pub fn colour_scheme_changed(&mut self, scheme: &str) -> Result<(), String> {
        let mut body = Vec::new();
        put_str(&mut body, "org.kde.kdeglobals.General");
        put_str(&mut body, "ColorScheme");
        body.extend_from_slice(b"\x01s\0");
        put_str(&mut body, scheme);
        let (path, iface) = ("/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings");
        self.write(4, None, path, iface, "SettingChanged", "ssv", &body).map(|_| ())
    }

    /// Say that KDE's settings of a kind changed (0 the colours, 1 the
    /// fonts), as its own settings do: its open apps take them in.
    pub fn kde_changed(&mut self, kind: i32) -> Result<(), String> {
        let mut body = kind.to_le_bytes().to_vec();
        body.extend_from_slice(&0i32.to_le_bytes());
        self.write(4, None, "/KGlobalSettings", "org.kde.KGlobalSettings", "notifyChange", "ii", &body).map(|_| ())
    }

    /// Tell everybody that asked to hear it that `member` happened, or only
    /// `to`.
    pub fn signal(&mut self, to: Option<&str>, path: &str, iface: &str, member: &str, said: &crate::body::Body) -> Result<(), String> {
        self.write(4, to, path, iface, member, &said.signature, &said.bytes).map(|_| ())
    }

    /// Wait for the next signal.
    pub fn wait(&mut self) -> Result<(), String> {
        loop {
            if self.read()?.kind == 4 {
                return Ok(());
            }
        }
    }

    /// Call `member` and go on: the answer is read with the rest, by the
    /// number this gives.
    pub fn ask(&mut self, to: &str, path: &str, iface: &str, member: &str, with: &crate::body::Body) -> Result<u32, String> {
        self.write(1, Some(to), path, iface, member, &with.signature, &with.bytes)
    }

    fn send(&mut self, to: &str, path: &str, iface: &str, member: &str, args: &[&str]) -> Result<u32, String> {
        let mut body = Vec::new();
        for arg in args {
            put_str(&mut body, arg);
        }
        self.write(1, Some(to), path, iface, member, &"s".repeat(args.len()), &body)
    }

    /// Send a message, a call (1) or a signal (4), whose `body` is of the
    /// types `signature` says: its number.
    #[allow(clippy::too_many_arguments)]
    fn write(
        &mut self,
        kind: u8,
        to: Option<&str>,
        path: &str,
        iface: &str,
        member: &str,
        signature: &str,
        body: &[u8],
    ) -> Result<u32, String> {
        let mut about = vec![(1, b'o', path), (2, b's', iface), (3, b's', member)];
        about.extend(to.map(|to| (6, b's', to)));
        self.put(kind, &about, None, signature, body)
    }

    /// Send a message of `kind`, its header's fields `about`, in answer to
    /// the call `answers` where it is an answer.
    fn put(
        &mut self,
        kind: u8,
        about: &[(u8, u8, &str)],
        answers: Option<u32>,
        signature: &str,
        body: &[u8],
    ) -> Result<u32, String> {
        self.put_with(kind, about, answers, signature, body, &[])
    }

    fn put_with(
        &mut self,
        kind: u8,
        about: &[(u8, u8, &str)],
        answers: Option<u32>,
        signature: &str,
        body: &[u8],
        files: &[i32],
    ) -> Result<u32, String> {
        self.serial += 1;
        let mut fields = Vec::new();
        for (code, kind, value) in about {
            field(&mut fields, *code, *kind, value);
        }
        if let Some(call) = answers {
            pad(&mut fields, 8);
            fields.extend_from_slice(&[5, 1, b'u', 0]);
            fields.extend_from_slice(&call.to_le_bytes());
        }
        if !signature.is_empty() {
            pad(&mut fields, 8);
            fields.extend_from_slice(&[8, 1, b'g', 0]);
            fields.push(signature.len() as u8);
            fields.extend_from_slice(signature.as_bytes());
            fields.push(0);
        }
        if !files.is_empty() {
            pad(&mut fields, 8);
            fields.extend_from_slice(&[9, 1, b'u', 0]);
            fields.extend_from_slice(&(files.len() as u32).to_le_bytes());
        }
        let mut message = vec![b'l', kind, 0, 1];
        message.extend_from_slice(&(body.len() as u32).to_le_bytes());
        message.extend_from_slice(&self.serial.to_le_bytes());
        message.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        message.extend_from_slice(&fields);
        pad(&mut message, 8);
        message.extend_from_slice(body);
        // The files go with the first of it.
        let sent = if files.is_empty() { 0 } else { send_files(&self.stream, &message, files)? };
        self.stream.write_all(&message[sent..]).map_err(|e| e.to_string())?;
        Ok(self.serial)
    }

    /// Whether a message is here already, read or not to be waited for by
    /// what watches the connection.
    pub fn has_kept(&self) -> bool {
        !self.kept.is_empty()
    }

    pub fn read(&mut self) -> Result<Message, String> {
        match self.kept.pop_front() {
            Some(message) => Ok(message),
            None => self.receive(),
        }
    }

    fn receive(&mut self) -> Result<Message, String> {
        let mut head = [0u8; 16];
        // What comes with any other message than an answer is closed again.
        let mut file = None;
        read_with(&mut self.stream, &mut head, &mut file).map_err(|e| format!("the session bus: {e}"))?;
        file = file.filter(|_| head[1] == 2);
        let big = head[0] != b'l';
        let long = |at: usize| {
            let four = head[at..at + 4].try_into().unwrap();
            if big { u32::from_be_bytes(four) } else { u32::from_le_bytes(four) }
        };
        let rest = (long(12) as usize).div_ceil(8) * 8 + long(4) as usize;
        if big || rest > 64 << 20 {
            // An app's own doing, which is not to end the others' service.
            std::io::copy(&mut (&self.stream).take(rest as u64), &mut std::io::sink()).map_err(|e| e.to_string())?;
            return Ok(Message::not_understood(&head));
        }
        let mut data = vec![0u8; 16 + rest];
        data[..16].copy_from_slice(&head);
        self.stream.read_exact(&mut data[16..]).map_err(|e| e.to_string())?;
        match Message::read(&data).map(|read| Message { file, ..read }) {
            // The answer to a call of ours is waited for.
            Err(error) if matches!(head[1], 2 | 3) => Err(error),
            read => Ok(read.unwrap_or_else(|_| Message::not_understood(&head))),
        }
    }
}

impl Message {
    /// One nobody acts on.
    fn not_understood(head: &[u8; 16]) -> Message {
        let none = String::new;
        let serial = u32::from_le_bytes(head[8..12].try_into().unwrap());
        Message { kind: 0, path: none(), iface: none(), member: none(), sender: none(), body: Vec::new(), serial, reply_to: 0, file: None }
    }

    /// A whole message.
    fn read(data: &[u8]) -> Result<Message, String> {
        let kind = data[1];
        // The header's fields: the call answered (5) and what the body is (8).
        let mut reader = Reader { data, at: 12 };
        let fields = reader.value(b"a(yv)")?;
        let mut reply_to = 0;
        let (mut signature, mut member, mut sender) = (String::new(), String::new(), String::new());
        let (mut path, mut iface) = (String::new(), String::new());
        if let Value::List(fields) = fields {
            for f in fields {
                if let Value::List(pair) = f {
                    match pair.as_slice() {
                        [Value::Int(5), Value::Int(n)] => reply_to = *n as u32,
                        [Value::Int(8), Value::Str(s)] => signature = s.clone(),
                        [Value::Int(1), Value::Str(s)] => path = s.clone(),
                        [Value::Int(2), Value::Str(s)] => iface = s.clone(),
                        [Value::Int(3), Value::Str(s)] => member = s.clone(),
                        [Value::Int(7), Value::Str(s)] => sender = s.clone(),
                        _ => {}
                    }
                }
            }
        }
        reader.align(8);
        let mut body = Vec::new();
        let sig = signature.as_bytes();
        let mut i = 0;
        while i < sig.len() {
            let end = single(sig, i)?;
            body.push(reader.value(&sig[i..end])?);
            i = end;
        }
        let serial = u32::from_le_bytes(data[8..12].try_into().unwrap());
        Ok(Message { kind, path, iface, member, sender, body, serial, reply_to, file: None })
    }
}

/// As much of `message` as goes at once, with `files`: how much that was.
fn send_files(stream: &UnixStream, message: &[u8], files: &[i32]) -> Result<usize, String> {
    let long = std::mem::size_of_val(files) as u32;
    // SAFETY: the sizes are of the same few descriptors, the room for them is
    // aligned as the header is, and everything pointed to outlives the call.
    unsafe {
        let mut room = vec![0u64; (libc::CMSG_SPACE(long) as usize).div_ceil(8)];
        let mut part = libc::iovec { iov_base: message.as_ptr() as *mut _, iov_len: message.len() };
        let mut head: libc::msghdr = std::mem::zeroed();
        head.msg_iov = &mut part;
        head.msg_iovlen = 1;
        head.msg_control = room.as_mut_ptr().cast();
        head.msg_controllen = libc::CMSG_SPACE(long) as _;
        let about = libc::CMSG_FIRSTHDR(&head);
        (*about).cmsg_level = libc::SOL_SOCKET;
        (*about).cmsg_type = libc::SCM_RIGHTS;
        (*about).cmsg_len = libc::CMSG_LEN(long) as _;
        std::ptr::copy_nonoverlapping(files.as_ptr(), libc::CMSG_DATA(about).cast(), files.len());
        let sent = libc::sendmsg(stream.as_raw_fd(), &head, libc::MSG_NOSIGNAL);
        usize::try_from(sent).map_err(|_| std::io::Error::last_os_error().to_string())
    }
}

/// Fill `data`, and take the first open file that comes with it: the kernel
/// closes any more, and those that come with what is read otherwise.
fn read_with(stream: &mut UnixStream, data: &mut [u8], file: &mut Option<OwnedFd>) -> std::io::Result<()> {
    const ONE: u32 = std::mem::size_of::<libc::c_int>() as u32;
    let mut at = 0;
    while at < data.len() {
        let mut room = [0u64; 4];
        let mut part = libc::iovec { iov_base: data[at..].as_mut_ptr().cast(), iov_len: data.len() - at };
        // SAFETY: a header all zeroes is a valid one; what it points to lives
        // across the call, with room for one descriptor, which is this
        // program's from then on.
        unsafe {
            let mut head: libc::msghdr = std::mem::zeroed();
            head.msg_iov = &mut part;
            head.msg_iovlen = 1;
            head.msg_control = room.as_mut_ptr().cast();
            head.msg_controllen = libc::CMSG_LEN(ONE) as _;
            let read = libc::recvmsg(stream.as_raw_fd(), &mut head, libc::MSG_CMSG_CLOEXEC);
            if read < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            let about = libc::CMSG_FIRSTHDR(&head);
            if !about.is_null() && (*about).cmsg_level == libc::SOL_SOCKET && (*about).cmsg_type == libc::SCM_RIGHTS {
                let given = OwnedFd::from_raw_fd(std::ptr::read_unaligned(libc::CMSG_DATA(about).cast::<libc::c_int>()));
                file.get_or_insert(given);
            }
            if read == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            at += read as usize;
        }
    }
    Ok(())
}

fn read_line(stream: &mut UnixStream) -> Result<String, String> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while !line.ends_with(b"\r\n") {
        stream.read_exact(&mut byte).map_err(|e| e.to_string())?;
        line.push(byte[0]);
        if line.len() > 512 {
            return Err("the session bus said too much".into());
        }
    }
    Ok(String::from_utf8_lossy(&line).trim().to_string())
}

pub fn pad(buf: &mut Vec<u8>, to: usize) {
    while buf.len() % to != 0 {
        buf.push(0);
    }
}

pub fn put_str(buf: &mut Vec<u8>, s: &str) {
    pad(buf, 4);
    buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    buf.push(0);
}

/// A header field: its code, and a variant of one string-like type.
/// The fields start at offset 16 of the message, a multiple of 8, so
/// their own alignment is the message's.
fn field(buf: &mut Vec<u8>, code: u8, kind: u8, value: &str) {
    pad(buf, 8);
    buf.extend_from_slice(&[code, 1, kind, 0]);
    put_str(buf, value);
}

/// Where the single complete type starting at `i` in `sig` ends.
fn single(sig: &[u8], i: usize) -> Result<usize, String> {
    match sig.get(i) {
        Some(b'a') => single(sig, i + 1),
        Some(open @ (b'(' | b'{')) => {
            let close = if *open == b'(' { b')' } else { b'}' };
            let mut j = i + 1;
            while sig.get(j) != Some(&close) {
                if j >= sig.len() {
                    return Err("a signature not closed".into());
                }
                j = single(sig, j)?;
            }
            Ok(j + 1)
        }
        Some(_) => Ok(i + 1),
        None => Err("an empty signature".into()),
    }
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn align(&mut self, to: usize) {
        self.at = self.at.div_ceil(to) * to;
    }

    fn take(&mut self, n: usize) -> Result<&[u8], String> {
        let bytes = self.data.get(self.at..self.at + n).ok_or("a message cut short")?;
        self.at += n;
        Ok(bytes)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.align(4);
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn string(&mut self, len: usize) -> Result<String, String> {
        let s = String::from_utf8_lossy(self.take(len)?).into_owned();
        self.take(1)?;
        Ok(s)
    }

    /// One value of the single complete type `sig`.
    fn value(&mut self, sig: &[u8]) -> Result<Value, String> {
        Ok(match sig[0] {
            b'y' => Value::Int(self.take(1)?[0] as i64),
            b'b' => Value::Bool(self.u32()? != 0),
            b'n' | b'q' => {
                self.align(2);
                let b = self.take(2)?;
                let raw = u16::from_le_bytes([b[0], b[1]]);
                Value::Int(if sig[0] == b'n' { raw as i16 as i64 } else { raw as i64 })
            }
            b'i' => Value::Int(self.u32()? as i32 as i64),
            b'u' | b'h' => Value::Int(self.u32()? as i64),
            b'x' | b't' => {
                self.align(8);
                Value::Int(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
            }
            b'd' => {
                self.align(8);
                Value::Float(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
            }
            b's' | b'o' => {
                let len = self.u32()? as usize;
                Value::Str(self.string(len)?)
            }
            b'g' => {
                let len = self.take(1)?[0] as usize;
                Value::Str(self.string(len)?)
            }
            b'v' => {
                let len = self.take(1)?[0] as usize;
                let inner = self.take(len)?.to_vec();
                self.take(1)?;
                if inner.is_empty() {
                    return Err("an empty variant".into());
                }
                self.value(&inner[..single(&inner, 0)?])?
            }
            b'a' => {
                let len = self.u32()? as usize;
                let elem = &sig[1..single(sig, 1)?];
                // Arrays of 8-aligned elements start aligned, even empty.
                if matches!(elem[0], b'x' | b't' | b'd' | b'(' | b'{') {
                    self.align(8);
                }
                let end = self.at + len;
                let mut items = Vec::new();
                while self.at < end {
                    items.push(self.value(elem)?);
                }
                if elem[0] == b'{' {
                    Value::Dict(
                        items
                            .into_iter()
                            .filter_map(|pair| match pair {
                                Value::List(mut kv) if kv.len() == 2 => {
                                    let v = kv.pop()?;
                                    Some((kv.pop()?, v))
                                }
                                _ => None,
                            })
                            .collect(),
                    )
                } else {
                    Value::List(items)
                }
            }
            b'(' | b'{' => {
                self.align(8);
                let mut items = Vec::new();
                let mut i = 1;
                while sig[i] != b')' && sig[i] != b'}' {
                    let end = single(sig, i)?;
                    items.push(self.value(&sig[i..end])?);
                    i = end;
                }
                Value::List(items)
            }
            other => return Err(format!("a type not understood: {}", other as char)),
        })
    }
}

/// A player, as written to `NOW_PLAYING`.
#[derive(Debug, Default, PartialEq)]
pub struct Player {
    pub bus: String,
    pub app: String,
    pub state: String,
    pub title: String,
    pub artist: String,
    pub previous: bool,
    pub next: bool,
}

impl Player {
    pub fn line(&self) -> String {
        let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.bus,
            clean(&self.app),
            self.state,
            clean(&self.title),
            clean(&self.artist),
            if self.previous { "1" } else { "0" },
            if self.next { "1" } else { "0" },
        )
    }
}

/// A player's `org.mpris.MediaPlayer2.Player` properties, as `GetAll`
/// gives them, and its name.
pub fn player(bus: &str, app: &str, props: &[(Value, Value)]) -> Player {
    let props: HashMap<&str, &Value> = props.iter().filter_map(|(k, v)| Some((k.str()?, v))).collect();
    let flag = |name: &str| matches!(props.get(name), Some(Value::Bool(true)));
    let mut title = String::new();
    let mut artist = String::new();
    if let Some(Value::Dict(meta)) = props.get("Metadata") {
        for (k, v) in meta {
            match (k.str(), v) {
                (Some("xesam:title"), Value::Str(s)) => title = s.clone(),
                (Some("xesam:artist"), Value::List(names)) => {
                    artist = names.iter().filter_map(Value::str).collect::<Vec<_>>().join(", ")
                }
                (Some("xesam:artist"), Value::Str(s)) => artist = s.clone(),
                _ => {}
            }
        }
    }
    let state = match props.get("PlaybackStatus").and_then(|v| v.str()) {
        Some("Playing") => "playing",
        Some("Paused") => "paused",
        _ => "stopped",
    };
    Player {
        bus: bus.to_string(),
        app: app.to_string(),
        state: state.to_string(),
        title,
        artist,
        previous: flag("CanGoPrevious"),
        next: flag("CanGoNext"),
    }
}

/// The players on `bus` now.
fn players(bus: &mut Bus) -> Result<Vec<Player>, String> {
    let names = bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "ListNames", &[])?;
    let mut found = Vec::new();
    let Some(Value::List(names)) = names.first() else {
        return Ok(found);
    };
    for name in names.iter().filter_map(Value::str).filter(|n| n.starts_with(PLAYERS)) {
        let props = match bus.call(name, PATH, "org.freedesktop.DBus.Properties", "GetAll", &[PLAYER]) {
            Ok(body) => body,
            Err(_) => continue,
        };
        let app = bus
            .call(name, PATH, "org.freedesktop.DBus.Properties", "Get", &["org.mpris.MediaPlayer2", "Identity"])
            .ok()
            .and_then(|b| b.first().and_then(|v| v.str().map(str::to_string)))
            .unwrap_or_else(|| name[PLAYERS.len()..].split('.').next().unwrap_or("").to_string());
        if let Some(Value::Dict(props)) = props.first() {
            found.push(player(name, &app, props));
        }
    }
    Ok(found)
}

fn write(players: &[Player]) {
    let text: String = players.iter().map(|p| p.line() + "\n").collect();
    let part = format!("{NOW_PLAYING}.{}", std::process::id());
    if std::fs::write(&part, text).is_ok() {
        let _ = std::fs::rename(&part, NOW_PLAYING);
    }
}

/// Watch the players on the session bus for as long as it runs, writing
/// them to `NOW_PLAYING` each time one comes, goes or changes.
pub fn watch() {
    std::thread::Builder::new()
        .name("now-playing".into())
        .spawn(|| {
            let Ok(mut bus) = Bus::soon() else { return };
            let rules = [
                "type='signal',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',path='/org/mpris/MediaPlayer2'",
                "type='signal',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
            ];
            for rule in rules {
                let _ = bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch", &[rule]);
            }
            let mut last = String::from("-");
            loop {
                bus.stirred = false;
                let Ok(found) = players(&mut bus) else { break };
                let now: String = found.iter().map(Player::line).collect();
                if now != last {
                    write(&found);
                    last = now;
                }
                if !bus.stirred && bus.wait().is_err() {
                    break;
                }
                // A burst of changes (a track changing says several at
                // once) is read once.
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = std::fs::remove_file(NOW_PLAYING);
        })
        .ok();
}

/// Press `button` ("playpause", "next", "previous", "play", "pause") of
/// the player on the bus as `bus`.
pub fn send(bus_name: &str, button: &str) -> Result<(), String> {
    if !bus_name.starts_with(PLAYERS) || bus_name.len() > 255 {
        return Err(format!("not a player: {bus_name}"));
    }
    let member = match button {
        "playpause" => "PlayPause",
        "play" => "Play",
        "pause" => "Pause",
        "next" => "Next",
        "previous" => "Previous",
        other => return Err(format!("no button `{other}`")),
    };
    let mut bus = Bus::session()?;
    bus.call(bus_name, PATH, PLAYER, member, &[]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_split_into_single_types() {
        let sig = b"sa{sv}as(ii)";
        assert_eq!(single(sig, 0).unwrap(), 1);
        assert_eq!(single(sig, 1).unwrap(), 6);
        assert_eq!(single(sig, 6).unwrap(), 8);
        assert_eq!(single(sig, 8).unwrap(), 12);
    }

    #[test]
    fn a_dict_of_variants_is_read() {
        // a{sv} holding "Rate" → d 1.0 and "CanGoNext" → b true.
        let mut body = Vec::new();
        let mut items = Vec::new();
        pad(&mut items, 8);
        put_str(&mut items, "Rate");
        items.extend_from_slice(&[1, b'd', 0]);
        pad(&mut items, 8);
        items.extend_from_slice(&1.0f64.to_le_bytes());
        pad(&mut items, 8);
        put_str(&mut items, "CanGoNext");
        items.extend_from_slice(&[1, b'b', 0]);
        pad(&mut items, 4);
        items.extend_from_slice(&1u32.to_le_bytes());
        // The array's length, then (at 8) its elements; `items` was laid
        // out from offset 0, so starting it at 8 keeps its alignment.
        body.extend_from_slice(&(items.len() as u32).to_le_bytes());
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&items);
        let mut reader = Reader { data: &body, at: 0 };
        let value = reader.value(b"a{sv}").unwrap();
        assert_eq!(
            value,
            Value::Dict(vec![
                (Value::Str("Rate".into()), Value::Float(1.0)),
                (Value::Str("CanGoNext".into()), Value::Bool(true)),
            ])
        );
    }

    #[test]
    fn a_player_is_read_from_its_properties() {
        let meta = Value::Dict(vec![
            (Value::Str("xesam:title".into()), Value::Str("Song\tOne".into())),
            (
                Value::Str("xesam:artist".into()),
                Value::List(vec![Value::Str("A".into()), Value::Str("B".into())]),
            ),
        ]);
        let props = vec![
            (Value::Str("PlaybackStatus".into()), Value::Str("Playing".into())),
            (Value::Str("Metadata".into()), meta),
            (Value::Str("CanGoNext".into()), Value::Bool(true)),
        ];
        let p = player("org.mpris.MediaPlayer2.vlc", "VLC", &props);
        assert_eq!(p.line(), "org.mpris.MediaPlayer2.vlc\tVLC\tplaying\tSong One\tA, B\t0\t1");
    }
}

/// Against the session bus there is: `cargo test -- --ignored`, with a
/// player running, prints the players as `NOW_PLAYING` has them.
#[cfg(test)]
mod on_a_bus_of_its_own {
    use super::*;
    use std::process::{Command, Stdio};

    /// One that connects, and ends with its connection held open by a child
    /// of its own.
    const LEFT: &str = r#"
import os, socket, sys, time
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
s.sendall(b"\0AUTH EXTERNAL " + str(os.getuid()).encode().hex().encode() + b"\r\n")
s.recv(200)
head = b"\x01\x01o\0" + (21).to_bytes(4, "little") + b"/org/freedesktop/DBus\0\0\0"
def field(code, kind, text):
    one = bytes([code, 1, kind, 0]) + len(text).to_bytes(4, "little") + text + b"\0"
    return one + b"\0" * (-len(one) % 8)
fields = field(1, 111, b"/org/freedesktop/DBus") + field(6, 115, b"org.freedesktop.DBus") + field(3, 115, b"Hello")
n = len(field(3, 115, b"Hello")); cut = 8 + 5 + 1
length = len(fields) - (n - cut)
s.sendall(b"BEGIN\r\n" + b"l\1\0\1" + (0).to_bytes(4, "little") + (1).to_bytes(4, "little") + length.to_bytes(4, "little") + fields)
time.sleep(0.3)
said = s.recv(4000)
at = said.index(b":1.")
print(said[at:said.index(b"\0", at)].decode(), flush=True)
if os.fork() == 0:
    os.close(1)
    time.sleep(5)
"#;

    struct Ends(std::process::Child);

    impl Drop for Ends {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn a_process_is_held_from_when_it_connected() {
        let path = std::env::temp_dir().join(format!("saule-bus-{}", std::process::id()));
        let path = path.to_str().unwrap();
        let _ = std::fs::remove_file(path);
        let daemon = Command::new("dbus-daemon").args(["--session", "--nofork", "--nosyslog", "--address", &format!("unix:path={path}")]).spawn();
        let Ok(daemon) = daemon.map(Ends) else {
            return; // A computer without one.
        };
        let mut bus = (0..100).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            Bus::at(path, true).ok()
        });
        let bus = bus.as_mut().unwrap();
        let own = bus.process_of(&bus.name.clone()).unwrap();
        assert_eq!(own.pid, std::process::id() as i32);
        let left = Command::new("python3").args(["-c", LEFT, path]).stderr(Stdio::inherit()).output().unwrap();
        let name = String::from_utf8(left.stdout).unwrap().trim().to_string();
        assert!(name.starts_with(":1."), "{name}");
        // The bus has no number for one that has ended, or it is known to.
        if bus.holds == Some(true) {
            assert_eq!(own.look(|pid| pid), Some(own.pid));
            assert!(bus.process_of(&name).is_none_or(|gone| gone.look(|_| ()).is_none()));
        }
        drop(daemon);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod on_the_bus {
    #[test]
    #[ignore]
    fn reads_the_players_on_the_bus() {
        let mut bus = super::Bus::session().unwrap();
        for p in super::players(&mut bus).unwrap() {
            println!("PLAYER {}", p.line());
        }
    }

    #[test]
    #[ignore]
    fn follows_a_player_changing() {
        super::watch();
        std::thread::sleep(std::time::Duration::from_millis(800));
        let before = std::fs::read_to_string(super::NOW_PLAYING).unwrap();
        super::send("org.mpris.MediaPlayer2.fake", "playpause").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(800));
        let after = std::fs::read_to_string(super::NOW_PLAYING).unwrap();
        println!("BEFORE {before}AFTER {after}");
        assert_ne!(before, after);
    }
}

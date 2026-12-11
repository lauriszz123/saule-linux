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
use std::os::unix::net::UnixStream;

/// Where the players are written, for the window manager to read.
pub const NOW_PLAYING: &str = "/tmp/saule-now-playing";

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
    fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// A message read off the bus: its kind (1 call, 2 reply, 3 error, 4
/// signal), the call it answers, and what it carries.
struct Message {
    kind: u8,
    reply_to: u32,
    body: Vec<Value>,
}

/// A connection to the session bus.
pub struct Bus {
    stream: UnixStream,
    serial: u32,
    /// Whether a signal came while waiting for an answer.
    pub stirred: bool,
}

impl Bus {
    /// The session bus in `DBUS_SESSION_BUS_ADDRESS` (`unix:path=…`).
    pub fn session() -> Result<Bus, String> {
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
        stream.write_all(b"BEGIN\r\n").map_err(|e| e.to_string())?;
        let mut bus = Bus { stream, serial: 0, stirred: false };
        bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", &[])?;
        Ok(bus)
    }

    /// Call `member` with string arguments, and wait for its answer.
    pub fn call(&mut self, to: &str, path: &str, iface: &str, member: &str, args: &[&str]) -> Result<Vec<Value>, String> {
        let serial = self.send(to, path, iface, member, args)?;
        loop {
            let message = self.read()?;
            match message.kind {
                2 if message.reply_to == serial => return Ok(message.body),
                3 if message.reply_to == serial => {
                    let why = message.body.first().and_then(Value::str).unwrap_or("").to_string();
                    return Err(format!("{member}: {why}"));
                }
                4 => self.stirred = true,
                _ => {}
            }
        }
    }

    /// Wait for the next signal.
    pub fn wait(&mut self) -> Result<(), String> {
        loop {
            if self.read()?.kind == 4 {
                return Ok(());
            }
        }
    }

    fn send(&mut self, to: &str, path: &str, iface: &str, member: &str, args: &[&str]) -> Result<u32, String> {
        self.serial += 1;
        let mut body = Vec::new();
        for arg in args {
            put_str(&mut body, arg);
        }
        let mut fields = Vec::new();
        field(&mut fields, 1, b'o', path);
        field(&mut fields, 2, b's', iface);
        field(&mut fields, 3, b's', member);
        field(&mut fields, 6, b's', to);
        if !args.is_empty() {
            pad(&mut fields, 8);
            fields.extend_from_slice(&[8, 1, b'g', 0]);
            fields.push(args.len() as u8);
            fields.extend(std::iter::repeat_n(b's', args.len()));
            fields.push(0);
        }
        let mut message = vec![b'l', 1, 0, 1];
        message.extend_from_slice(&(body.len() as u32).to_le_bytes());
        message.extend_from_slice(&self.serial.to_le_bytes());
        message.extend_from_slice(&(fields.len() as u32).to_le_bytes());
        message.extend_from_slice(&fields);
        pad(&mut message, 8);
        message.extend_from_slice(&body);
        self.stream.write_all(&message).map_err(|e| e.to_string())?;
        Ok(self.serial)
    }

    fn read(&mut self) -> Result<Message, String> {
        let mut head = [0u8; 16];
        self.stream.read_exact(&mut head).map_err(|e| format!("the session bus: {e}"))?;
        if head[0] != b'l' {
            return Err("a big-endian message, not understood".into());
        }
        let kind = head[1];
        let body_len = u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize;
        let fields_len = u32::from_le_bytes(head[12..16].try_into().unwrap()) as usize;
        let rest = fields_len.div_ceil(8) * 8 + body_len;
        if rest > 64 << 20 {
            return Err("a message too long".into());
        }
        let mut data = vec![0u8; 16 + rest];
        data[..16].copy_from_slice(&head);
        self.stream.read_exact(&mut data[16..]).map_err(|e| e.to_string())?;
        // The header's fields: the call answered (5) and what the body is (8).
        let mut reader = Reader { data: &data, at: 12 };
        let fields = reader.value(b"a(yv)")?;
        let mut reply_to = 0;
        let mut signature = String::new();
        if let Value::List(fields) = fields {
            for f in fields {
                if let Value::List(pair) = f {
                    match pair.as_slice() {
                        [Value::Int(5), Value::Int(n)] => reply_to = *n as u32,
                        [Value::Int(8), Value::Str(s)] => signature = s.clone(),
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
        Ok(Message { kind, reply_to, body })
    }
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

fn pad(buf: &mut Vec<u8>, to: usize) {
    while buf.len() % to != 0 {
        buf.push(0);
    }
}

fn put_str(buf: &mut Vec<u8>, s: &str) {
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
            // The bus is started just before; it may take a moment.
            let mut bus = None;
            for _ in 0..20 {
                match Bus::session() {
                    Ok(b) => {
                        bus = Some(b);
                        break;
                    }
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(250)),
                }
            }
            let Some(mut bus) = bus else { return };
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

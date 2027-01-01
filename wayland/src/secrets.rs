//! Where apps keep passwords and sign-ins: `org.freedesktop.secrets` on
//! their session bus, which libsecret, Chromium and every Electron app ask
//! for. Without it Chromium keeps passwords in the clear, and an app that
//! will not (Claude) forgets its sign-in each time it is closed.
//!
//! GNOME's own is a daemon with fifteen packages behind it, and a password
//! of its own to be asked for. Here it is one keyring in one file of the
//! person's home (`FILE`), which only their account can read, and which is
//! always open, as a home is: an app of theirs could read what another
//! keeps there, as it can the other's files.
//!
//! A thread answers the bus, waiting on it alone; the file is read when
//! something is first asked, and written as something is kept. What is on
//! the bus is as the Secret Service's specification has it: one collection,
//! by whatever name it is asked for, but for `session`, whose items are
//! gone with the bridge. No prompts, and secrets are carried as they are:
//! the bus is the person's own.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::body::{array, bytes, long, pairs, strings, variant, Body};
use crate::media::{pad, put_str, Bus, Message, Value};

const NAME: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const PASSING: &str = "/org/freedesktop/secrets/collection/session";
const SESSION: &str = "/org/freedesktop/secrets/session/plain";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// No prompt, no object.
const NONE: &str = "/";

/// In the person's home.
const FILE: &str = ".local/share/keyrings/saule.keys";

const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const GONE: &str = "org.freedesktop.Secret.Error.NoSuchObject";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

type Answer = Result<Body, &'static str>;

#[derive(Debug, Clone, PartialEq)]
struct Item {
    number: u64,
    /// Only until the bridge ends.
    passing: bool,
    label: String,
    attributes: Vec<(String, String)>,
    secret: Vec<u8>,
    /// What the secret is ("text/plain").
    kind: String,
    created: u64,
    changed: u64,
}

impl Item {
    fn path(&self) -> String {
        format!("{}/{}", if self.passing { PASSING } else { LOGIN }, self.number)
    }

    fn fits(&self, wanted: &[(String, String)]) -> bool {
        wanted.iter().all(|pair| self.attributes.contains(pair))
    }

    /// `(oayays)`: the session, what the secret is locked with (nothing),
    /// the secret and what it is.
    fn write_secret(&self, out: &mut Vec<u8>) {
        pad(out, 8);
        put_str(out, SESSION);
        bytes(out, &[]);
        bytes(out, &self.secret);
        put_str(out, &self.kind);
    }

    fn line(&self) -> String {
        let secret: String = self.secret.iter().map(|b| format!("{b:02x}")).collect();
        let mut line = format!("{}\t{}\t{}\t{}\t{}\t{secret}", self.number, self.created, self.changed, escaped(&self.kind), escaped(&self.label));
        for (name, value) in &self.attributes {
            line.push_str(&format!("\t{}\t{}", escaped(name), escaped(value)));
        }
        line.push('\n');
        line
    }

    fn read(line: &str) -> Option<Item> {
        let fields: Vec<&str> = line.split('\t').collect();
        let [number, created, changed, kind, label, secret, attributes @ ..] = &fields[..] else {
            return None;
        };
        let secret = (0..secret.len()).step_by(2).map(|i| u8::from_str_radix(secret.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
        Some(Item {
            number: number.parse().ok()?,
            passing: false,
            label: plain(label),
            attributes: attributes.chunks_exact(2).map(|pair| (plain(pair[0]), plain(pair[1]))).collect(),
            secret,
            kind: plain(kind),
            created: created.parse().ok()?,
            changed: changed.parse().ok()?,
        })
    }
}

/// `text` in one field of one line.
fn escaped(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', "\\n").replace('\r', "\\r")
}

fn plain(field: &str) -> String {
    let mut out = String::new();
    let mut chars = field.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('t') => '\t',
                Some('n') => '\n',
                Some('r') => '\r',
                Some(other) => other,
                None => break,
            },
            other => other,
        });
    }
    out
}

struct Keyring {
    file: PathBuf,
    /// None until something is asked of it.
    items: Option<Vec<Item>>,
}

/// Which object a call is of.
enum Of {
    Service,
    Collection { passing: bool },
    Item(usize),
}

impl Keyring {
    fn new(file: PathBuf) -> Keyring {
        Keyring { file, items: None }
    }

    fn items(&mut self) -> &mut Vec<Item> {
        let file = &self.file;
        self.items.get_or_insert_with(|| {
            let text = std::fs::read_to_string(file).unwrap_or_default();
            text.lines().filter_map(Item::read).collect()
        })
    }

    /// Written whole beside itself first: a computer turned off meanwhile
    /// has the one before.
    fn keep(&mut self) -> Result<(), &'static str> {
        let text: String = self.items().iter().filter(|item| !item.passing).map(Item::line).collect();
        let write = || -> std::io::Result<()> {
            let folder = self.file.parent().unwrap_or(Path::new("/"));
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
            let part = self.file.with_extension("new");
            let _ = std::fs::remove_file(&part);
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
            out.write_all(text.as_bytes())?;
            out.sync_all()?;
            std::fs::rename(&part, &self.file)
        };
        write().map_err(|error| {
            eprintln!("saule-wayland: a password could not be kept: {error}");
            FAILED
        })
    }

    fn of(&mut self, path: &str) -> Option<Of> {
        if path == ROOT {
            return Some(Of::Service);
        }
        let rest = path.strip_prefix(ROOT)?;
        if let Some(name) = rest.strip_prefix("/aliases/").or_else(|| rest.strip_prefix("/collection/")) {
            if !name.contains('/') {
                return Some(Of::Collection { passing: name == "session" });
            }
        }
        self.items().iter().position(|item| item.path() == path).map(Of::Item)
    }

    /// The items with all of `wanted`, of one collection or of both.
    fn found(&mut self, wanted: &[(String, String)], passing: Option<bool>) -> Vec<String> {
        let here = |item: &&Item| passing.is_none_or(|passing| item.passing == passing) && item.fits(wanted);
        self.items().iter().filter(here).map(Item::path).collect()
    }

    fn called(&mut self, path: &str, iface: &str, member: &str, body: &[Value], now: u64) -> Answer {
        let of = self.of(path).ok_or(GONE)?;
        if iface == PROPERTIES {
            return self.property(of, member, body, now);
        }
        match (of, member, body) {
            (Of::Service, "OpenSession", [Value::Str(way), ..]) => {
                // Asked for a locked one first: told there is none, all of
                // them go on with this.
                if way != "plain" {
                    return Err(NOT_SUPPORTED);
                }
                Ok(Body::default().with("v", |out| variant(out, "s", |out| put_str(out, ""))).path(SESSION))
            }
            (Of::Service, "SearchItems", [wanted]) => {
                let found = self.found(&attributes(wanted), None);
                Ok(Body::default().paths(found.iter().map(String::as_str)).paths([]))
            }
            (Of::Service, "Unlock" | "Lock", [Value::List(objects)]) => {
                // Always open.
                let objects = objects.iter().filter_map(Value::str).filter(|_| member == "Unlock");
                Ok(Body::default().paths(objects).path(NONE))
            }
            (Of::Service, "GetSecrets", [Value::List(objects), ..]) => {
                let wanted: Vec<&str> = objects.iter().filter_map(Value::str).collect();
                let items = self.items();
                Ok(Body::default().with("a{o(oayays)}", |out| {
                    array(out, 8, |out| {
                        for item in items.iter().filter(|item| wanted.contains(&item.path().as_str())) {
                            pad(out, 8);
                            put_str(out, &item.path());
                            item.write_secret(out);
                        }
                    })
                }))
            }
            (Of::Service, "ReadAlias", [Value::Str(name)]) => Ok(Body::default().path(match name.as_str() {
                "default" | "login" => LOGIN,
                "session" => PASSING,
                _ => NONE,
            })),
            (Of::Service, "SetAlias", _) => Ok(Body::default()),
            (Of::Service, "CreateCollection", _) => Ok(Body::default().path(LOGIN).path(NONE)),
            (Of::Collection { passing }, "SearchItems", [wanted]) => {
                let found = self.found(&attributes(wanted), Some(passing));
                Ok(Body::default().paths(found.iter().map(String::as_str)))
            }
            (Of::Collection { passing }, "CreateItem", [Value::Dict(about), Value::List(secret), replace]) => {
                self.create(passing, about, secret, *replace == Value::Bool(true), now)
            }
            // The one keyring there is stays.
            (Of::Collection { .. }, "Delete", _) => Err(NOT_SUPPORTED),
            (Of::Item(at), "Delete", _) => {
                self.items().remove(at);
                self.keep()?;
                Ok(Body::default().path(NONE))
            }
            (Of::Item(at), "GetSecret", _) => {
                let item = &self.items()[at];
                Ok(Body::default().with("(oayays)", |out| item.write_secret(out)))
            }
            (Of::Item(at), "SetSecret", [Value::List(secret)]) => {
                let (secret, kind) = secret_of(secret).ok_or(INVALID)?;
                let item = &mut self.items()[at];
                (item.secret, item.kind, item.changed) = (secret, kind, now);
                self.keep()?;
                Ok(Body::default())
            }
            _ => Err(UNKNOWN),
        }
    }

    fn create(&mut self, passing: bool, about: &[(Value, Value)], secret: &[Value], replace: bool, now: u64) -> Answer {
        let (secret, kind) = secret_of(secret).ok_or(INVALID)?;
        let said = |name: &str| about.iter().find(|(key, _)| key.str().is_some_and(|key| key.ends_with(name))).map(|(_, value)| value);
        let label = said(".Label").and_then(Value::str).unwrap_or("").to_string();
        let mut attributes = said(".Attributes").map(attributes).unwrap_or_default();
        attributes.sort();
        let items = self.items();
        let same = items.iter_mut().find(|item| replace && item.passing == passing && item.attributes == attributes);
        let path = match same {
            Some(item) => {
                (item.label, item.secret, item.kind, item.changed) = (label, secret, kind, now);
                item.path()
            }
            None => {
                let number = items.iter().map(|item| item.number).max().unwrap_or(0) + 1;
                items.push(Item { number, passing, label, attributes, secret, kind, created: now, changed: now });
                items[items.len() - 1].path()
            }
        };
        if !passing {
            self.keep()?;
        }
        Ok(Body::default().path(&path).path(NONE))
    }

    fn property(&mut self, of: Of, member: &str, body: &[Value], now: u64) -> Answer {
        match (member, body) {
            ("Get", [_, Value::Str(name)]) => {
                let all = self.properties(&of);
                let (_, kind, value) = all.into_iter().find(|(known, _, _)| known == name).ok_or(INVALID)?;
                Ok(Body::default().with("v", |out| variant(out, kind, |out| value.write(out))))
            }
            ("GetAll", _) => {
                let all = self.properties(&of);
                Ok(Body::default().with("a{sv}", |out| {
                    array(out, 8, |out| {
                        for (name, kind, value) in all {
                            pad(out, 8);
                            put_str(out, name);
                            variant(out, kind, |out| value.write(out));
                        }
                    })
                }))
            }
            ("Set", [_, Value::Str(name), value]) => {
                let Of::Item(at) = of else {
                    // A collection's label, which nothing here shows.
                    return Ok(Body::default());
                };
                let item = &mut self.items()[at];
                match (name.as_str(), value) {
                    ("Label", Value::Str(label)) => item.label = label.clone(),
                    ("Attributes", Value::Dict(_)) => {
                        item.attributes = attributes(value);
                        item.attributes.sort();
                    }
                    _ => return Err(INVALID),
                }
                item.changed = now;
                self.keep()?;
                Ok(Body::default())
            }
            _ => Err(UNKNOWN),
        }
    }

    fn properties(&mut self, of: &Of) -> Vec<(&'static str, &'static str, Known)> {
        match *of {
            Of::Service => vec![("Collections", "ao", Known::Names(vec![LOGIN.into(), PASSING.into()]))],
            Of::Collection { passing } => {
                let items = self.items().iter().filter(|item| item.passing == passing);
                let (paths, times): (Vec<String>, Vec<(u64, u64)>) = items.map(|item| (item.path(), (item.created, item.changed))).unzip();
                vec![
                    ("Items", "ao", Known::Names(paths)),
                    ("Label", "s", Known::Text(if passing { "session" } else { "Login" }.into())),
                    ("Locked", "b", Known::No),
                    ("Created", "t", Known::Time(times.iter().map(|t| t.0).min().unwrap_or(0))),
                    ("Modified", "t", Known::Time(times.iter().map(|t| t.1).max().unwrap_or(0))),
                ]
            }
            Of::Item(at) => {
                let item = &self.items()[at];
                let schema = item.attributes.iter().find(|(name, _)| name == "xdg:schema").map(|(_, value)| value.clone());
                vec![
                    ("Locked", "b", Known::No),
                    ("Attributes", "a{ss}", Known::Pairs(item.attributes.clone())),
                    ("Label", "s", Known::Text(item.label.clone())),
                    ("Type", "s", Known::Text(schema.unwrap_or_else(|| "org.freedesktop.Secret.Generic".into()))),
                    ("Created", "t", Known::Time(item.created)),
                    ("Modified", "t", Known::Time(item.changed)),
                ]
            }
        }
    }
}

/// A property's value.
enum Known {
    No,
    Time(u64),
    Text(String),
    Names(Vec<String>),
    Pairs(Vec<(String, String)>),
}

impl Known {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Known::No => crate::body::number(out, 0),
            Known::Time(t) => long(out, *t),
            Known::Text(text) => put_str(out, text),
            Known::Names(names) => strings(out, names.iter().map(String::as_str)),
            Known::Pairs(all) => pairs(out, all),
        }
    }
}

fn attributes(value: &Value) -> Vec<(String, String)> {
    let Value::Dict(pairs) = value else {
        return Vec::new();
    };
    pairs.iter().filter_map(|(name, value)| Some((name.str()?.to_string(), value.str()?.to_string()))).collect()
}

/// The secret in an `(oayays)`, and what it is.
fn secret_of(parts: &[Value]) -> Option<(Vec<u8>, String)> {
    let [_, _, Value::List(secret), Value::Str(kind)] = parts else {
        return None;
    };
    let secret = secret.iter().map(|b| if let Value::Int(b) = b { *b as u8 } else { 0 }).collect();
    Some((secret, kind.clone()))
}

pub fn watch() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let keyring = Keyring::new(Path::new(&home).join(FILE));
    let _ = std::thread::Builder::new().name("secrets".into()).stack_size(256 << 10).spawn(move || {
        if let Err(e) = Bus::soon().and_then(|bus| serve(bus, keyring)) {
            eprintln!("saule-wayland: apps have nowhere to keep passwords: {e}");
        }
    });
}

fn serve(mut bus: Bus, mut keyring: Keyring) -> Result<(), String> {
    bus.own(NAME)?;
    loop {
        let message = bus.read()?;
        if message.kind == 1 {
            answer(&mut bus, &mut keyring, &message)?;
        }
    }
}

fn answer(bus: &mut Bus, keyring: &mut Keyring, message: &Message) -> Result<(), String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    match keyring.called(&message.path, &message.iface, &message.member, &message.body, now) {
        Ok(body) => bus.reply(message, &body.signature, &body.bytes),
        Err(error) => bus.refuse(message, error),
    }
}

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;

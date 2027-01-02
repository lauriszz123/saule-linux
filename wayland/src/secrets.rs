//! Where apps keep passwords and sign-ins: `org.freedesktop.secrets` on
//! their session bus, which libsecret, Chromium and every Electron app ask
//! for. Without it Chromium keeps passwords in the clear, and an app that
//! will not (Claude) forgets its sign-in each time it is closed.
//!
//! GNOME's own is a daemon with fifteen packages behind it, and a password
//! of its own to be asked for. Here it is one file that init keeps, root's
//! alone (`../../init/src/bridge_line.rs`), and this is the one way to it:
//! always open, and each app is told of its own items and no other's. Which
//! app asks is its group's to say (`owner`), as every app runs as the same
//! account. It is not encrypted.
//!
//! The file was in the person's home before, and said of no item whose it
//! was. Init has that one (`../../init/src/older.rs`), and it is taken in
//! (`Keyring::open`). An item that names its app for certain (`surely`) is
//! that app's from when it next asks; of any other, the app that looks for
//! it is asked about (`old_secrets.rs`). An older version of the system that
//! ran meanwhile may have left more, which are taken in alike, but for that
//! each is asked about.
//!
//! A thread answers the bus, waiting on it alone; the file is read when
//! something is first asked, and written as something is kept. What is on
//! the bus is as the Secret Service's specification has it: one collection,
//! by whatever name it is asked for, but for `session`, whose items are
//! gone with the bridge. Nothing is locked but what is asked about, and
//! secrets are carried as they are: the bus is the person's own.

use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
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

/// In the person's home: where they are kept on another desktop, where apps
/// are not told apart.
const FILE: &str = ".local/share/keyrings/saule.keys";

const NOT_SUPPORTED: &str = "org.freedesktop.DBus.Error.NotSupported";
const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const UNKNOWN: &str = "org.freedesktop.DBus.Error.UnknownMethod";
const GONE: &str = "org.freedesktop.Secret.Error.NoSuchObject";
const IS_LOCKED: &str = "org.freedesktop.Secret.Error.IsLocked";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";
const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// Whose an item from the old file is until its app is known for certain;
/// and one an older version of the system saved since.
const UNKNOWN_OWNER: &str = "?";
const LATER: &str = "?+";
/// The first line of what init keeps: the old file has been looked for.
const MOVED: &str = "#2";

type Answer = Result<Body, &'static str>;

#[derive(Debug, Clone, PartialEq)]
struct Item {
    /// The app it is of, as its group says (`apart::who`): no other is told
    /// it is there.
    owner: String,
    /// The apps that were refused it, while it is nobody's.
    refused: Vec<String>,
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

    /// Whether it has these, and no others.
    fn same(&self, attributes: &[(String, String)]) -> bool {
        self.attributes.len() == attributes.len() && self.fits(attributes)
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
        let mut line = if self.owner.is_empty() { String::new() } else { format!("@{}", escaped(&self.owner)) };
        for app in &self.refused {
            line += &format!(" {app}");
        }
        if !line.is_empty() {
            line.push('\t');
        }
        line += &format!("{}\t{}\t{}\t{}\t{}\t{secret}", self.number, self.created, self.changed, escaped(&self.kind), escaped(&self.label));
        for (name, value) in &self.attributes {
            line.push_str(&format!("\t{}\t{}", escaped(name), escaped(value)));
        }
        line.push('\n');
        line
    }

    fn read(line: &str) -> Option<Item> {
        let (owner, line) = match line.strip_prefix('@') {
            Some(line) => line.split_once('\t')?,
            None => ("", line),
        };
        // No app's id has a space in it.
        let (owner, refused) = match owner.split_once(' ') {
            Some((old, apps)) if [UNKNOWN_OWNER, LATER].contains(&old) => (old, apps.split(' ').map(str::to_string).collect()),
            _ => (owner, Vec::new()),
        };
        let fields: Vec<&str> = line.split('\t').collect();
        let [number, created, changed, kind, label, secret, attributes @ ..] = &fields[..] else {
            return None;
        };
        let secret = (0..secret.len()).step_by(2).map(|i| u8::from_str_radix(secret.get(i..i + 2)?, 16).ok()).collect::<Option<_>>()?;
        Some(Item {
            owner: plain(owner),
            refused,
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

/// Where the items are kept.
enum Place {
    /// By init, where no app can read (`../../init/src/bridge_line.rs`).
    Init,
    File(PathBuf),
    /// As init does, in the tests: the passwords, and what an older version
    /// left.
    #[cfg(test)]
    Both(PathBuf, PathBuf),
}

/// What init has by `word`.
fn from_init(word: &str) -> std::io::Result<String> {
    let file = crate::apart::ask_init(word, None)?.pop().ok_or(std::io::ErrorKind::NotFound)?;
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::fs::File::from(file), &mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

impl Place {
    fn read(&self) -> std::io::Result<String> {
        match self {
            Place::Init => from_init("passwords"),
            #[cfg(test)]
            Place::Both(path, _) => Place::File(path.clone()).read(),
            Place::File(path) => match std::fs::read_to_string(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
                read => read,
            },
        }
    }

    /// Those an older version of the system left, if they are not taken in.
    fn older(&self) -> std::io::Result<String> {
        match self {
            Place::Init => from_init("older"),
            Place::File(_) => Ok(String::new()),
            #[cfg(test)]
            Place::Both(_, older) => Place::File(older.clone()).read(),
        }
    }

    /// They are kept now.
    fn taken(&self) -> std::io::Result<()> {
        match self {
            Place::Init => crate::apart::ask_init("taken", None).map(|_| ()),
            Place::File(_) => Ok(()),
            #[cfg(test)]
            Place::Both(_, older) => std::fs::remove_file(older),
        }
    }

    /// Whether whose each is is known here at all.
    fn apart(&self) -> bool {
        !matches!(self, Place::File(_))
    }

    /// Written whole beside itself first: a computer turned off meanwhile
    /// has the one before.
    fn write(&self, text: &str) -> std::io::Result<()> {
        match self {
            Place::Init => {
                // SAFETY: a name that lives across the call; the descriptor
                // is new.
                let mut file = unsafe {
                    let fd = libc::memfd_create(c"passwords".as_ptr(), libc::MFD_CLOEXEC);
                    if fd < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(fd)
                };
                file.write_all(text.as_bytes())?;
                crate::apart::ask_init("keep", Some(&file.into())).map(|_| ())
            }
            #[cfg(test)]
            Place::Both(path, _) => Place::File(path.clone()).write(text),
            Place::File(path) => {
                let folder = path.parent().unwrap_or(Path::new("/"));
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
                let part = path.with_extension("new");
                let _ = std::fs::remove_file(&part);
                let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
                out.write_all(text.as_bytes())?;
                out.sync_all()?;
                std::fs::rename(&part, path)
            }
        }
    }
}

struct Keyring {
    place: Place,
    /// Apps that have been looked up among the old file's items.
    tried: Vec<String>,
    /// None until something is asked of it.
    items: Option<Vec<Item>>,
    /// Lines that are no item, kept as they are.
    odd: Vec<String>,
    /// What is asked about.
    old: old::Old,
    /// The name on the bus of who is calling.
    caller: String,
}

/// Which object a call is of.
enum Of {
    Service,
    Collection { passing: bool },
    Item(usize),
    /// An old one whose question is open.
    Locked(usize),
    Prompt(u64),
}

impl Keyring {
    fn new(place: Place) -> Keyring {
        Keyring { place, tried: Vec::new(), items: None, odd: Vec::new(), old: old::Old::default(), caller: String::new() }
    }

    /// Read what is kept, the first time anything is asked; where it cannot
    /// be read nothing is answered, and nothing written over it.
    fn open(&mut self) -> Result<(), &'static str> {
        if self.items.is_some() {
            return Ok(());
        }
        let failed = |error: std::io::Error| {
            eprintln!("saule-wayland: the passwords could not be read: {error}");
            FAILED
        };
        let text = self.place.read().map_err(failed)?;
        let older = self.place.older().map_err(failed)?;
        let (mut items, mut odd) = (Vec::new(), Vec::new());
        for line in text.lines().filter(|line| !line.is_empty() && *line != MOVED) {
            match Item::read(line) {
                Some(item) => items.push(item),
                None => odd.push(line.to_string()),
            }
        }
        (self.items, self.odd) = (Some(items), odd);
        if !older.is_empty() {
            let first = text.lines().next() != Some(MOVED);
            self.take_in(&older, if first { UNKNOWN_OWNER } else { LATER });
            if let Err(error) = self.keep() {
                self.items = None;
                return Err(error);
            }
            // On the disk now. Said in vain, they are taken in once more,
            // and found to be here.
            if let Err(error) = self.place.taken() {
                eprintln!("saule-wayland: the passwords' old file is still there: {error}");
            }
        }
        Ok(())
    }

    /// Take in what an older version left, as `owner`'s: all that is not here
    /// already. What is here stays as it is, whatever became of it there: a
    /// password changed there is one more.
    fn take_in(&mut self, text: &str, owner: &str) {
        for line in text.lines().filter(|line| !line.is_empty() && *line != MOVED) {
            let Some(mut item) = Item::read(line) else {
                if !self.odd.iter().any(|odd| odd == line) {
                    self.odd.push(line.to_string());
                }
                continue;
            };
            let items = self.items.get_or_insert_with(Vec::new);
            if items.iter().any(|one| one.secret == item.secret && one.same(&item.attributes)) {
                continue;
            }
            if items.iter().any(|one| one.number == item.number) {
                item.number = next(items);
            }
            (item.owner, item.refused) = (owner.to_string(), Vec::new());
            items.push(item);
        }
    }

    fn items(&mut self) -> &mut Vec<Item> {
        self.items.get_or_insert_with(Vec::new)
    }

    fn text(&self) -> String {
        let mut text = if self.place.apart() { format!("{MOVED}\n") } else { String::new() };
        text.extend(self.items.iter().flatten().filter(|item| !item.passing).map(Item::line));
        for line in &self.odd {
            text += line;
            text.push('\n');
        }
        text
    }

    fn keep(&mut self) -> Result<(), &'static str> {
        self.place.write(&self.text()).map_err(|error| {
            eprintln!("saule-wayland: a password could not be kept: {error}");
            FAILED
        })
    }

    /// Items of the old file that are `who`'s for certain, among the apps
    /// installed (`all`, their ids), made its own.
    fn claim(&mut self, who: &str, all: &[String]) {
        let mut claimed = false;
        for item in self.items().iter_mut().filter(|item| item.owner == UNKNOWN_OWNER) {
            if surely(&item.attributes, who, all) {
                item.owner = who.to_string();
                item.refused.clear();
                claimed = true;
            }
        }
        if claimed {
            // Not kept, it is claimed again the next time.
            let _ = self.keep();
        }
    }

    fn of(&mut self, who: &str, path: &str) -> Option<Of> {
        if path == ROOT {
            return Some(Of::Service);
        }
        let rest = path.strip_prefix(ROOT)?;
        if let Some(name) = rest.strip_prefix("/aliases/").or_else(|| rest.strip_prefix("/collection/")) {
            if !name.contains('/') {
                return Some(Of::Collection { passing: name == "session" });
            }
        }
        if let Some(number) = rest.strip_prefix("/prompt/").and_then(|number| number.parse().ok()) {
            return self.has_prompt(who, number).then_some(Of::Prompt(number));
        }
        let at = self.items().iter().position(|item| item.path() == path)?;
        let (owner, number) = (self.items()[at].owner == who, self.items()[at].number);
        if owner {
            return Some(Of::Item(at));
        }
        self.asked_about(who, number).map(|_| Of::Locked(at))
    }

    /// `who`'s items with all of `wanted`, of one collection or of both: the
    /// last changed first, which is the one most apps take.
    fn found(&mut self, who: &str, wanted: &[(String, String)], passing: Option<bool>) -> Vec<String> {
        let here = |item: &&Item| item.owner == who && passing.is_none_or(|passing| item.passing == passing) && item.fits(wanted);
        let mut found: Vec<&Item> = self.items().iter().filter(here).collect();
        found.sort_by_key(|item| std::cmp::Reverse(item.changed));
        found.into_iter().map(Item::path).collect()
    }

    fn called(&mut self, who: &str, path: &str, iface: &str, member: &str, body: &[Value], now: u64) -> Answer {
        self.open()?;
        let of = self.of(who, path).ok_or(GONE)?;
        if iface == PROPERTIES {
            return self.property(who, of, member, body, now);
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
                let wanted = attributes(wanted);
                let (found, old) = (self.found(who, &wanted, None), self.old_ones(who, &wanted));
                Ok(Body::default().paths(found.iter().map(String::as_str)).paths(old.iter().map(String::as_str)))
            }
            (Of::Service, "Lock", [Value::List(_)]) => Ok(Body::default().paths([]).path(NONE)),
            (Of::Service, "Unlock", [Value::List(objects)]) => {
                // All open but the old ones, which wait for the answer.
                let (mut open, mut waiting) = (Vec::new(), Vec::new());
                for object in objects.iter().filter_map(Value::str) {
                    match self.of(who, object) {
                        Some(Of::Locked(at)) => waiting.push(self.items()[at].number),
                        Some(_) => open.push(object),
                        None => {}
                    }
                }
                let prompt = if waiting.is_empty() { NONE.to_string() } else { self.prompt(who, waiting) };
                Ok(Body::default().paths(open).path(&prompt))
            }
            (Of::Prompt(number), "Prompt" | "Dismiss", _) => {
                let caller = self.caller.clone();
                self.wait_at(number, &caller, member == "Dismiss");
                Ok(Body::default())
            }
            (Of::Locked(_), "GetSecret" | "SetSecret" | "Delete", _) => Err(IS_LOCKED),
            (Of::Service, "GetSecrets", [Value::List(objects), ..]) => {
                let wanted: Vec<&str> = objects.iter().filter_map(Value::str).collect();
                let items = self.items();
                Ok(Body::default().with("a{o(oayays)}", |out| {
                    array(out, 8, |out| {
                        for item in items.iter().filter(|item| item.owner == who && wanted.contains(&item.path().as_str())) {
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
                let wanted = attributes(wanted);
                let mut found = self.found(who, &wanted, Some(passing));
                if !passing {
                    found.extend(self.old_ones(who, &wanted));
                }
                Ok(Body::default().paths(found.iter().map(String::as_str)))
            }
            (Of::Collection { passing }, "CreateItem", [Value::Dict(about), Value::List(secret), replace]) => {
                self.create(who, passing, about, secret, *replace == Value::Bool(true), now)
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

    fn create(&mut self, who: &str, passing: bool, about: &[(Value, Value)], secret: &[Value], replace: bool, now: u64) -> Answer {
        let (secret, kind) = secret_of(secret).ok_or(INVALID)?;
        let said = |name: &str| about.iter().find(|(key, _)| key.str().is_some_and(|key| key.ends_with(name))).map(|(_, value)| value);
        let label = said(".Label").and_then(Value::str).unwrap_or("").to_string();
        let mut attributes = said(".Attributes").map(attributes).unwrap_or_default();
        attributes.sort();
        let items = self.items();
        let same = items.iter_mut().filter(|item| replace && item.owner == who && item.passing == passing && item.same(&attributes));
        let same = same.max_by_key(|item| item.changed);
        let path = match same {
            Some(item) => {
                (item.label, item.secret, item.kind, item.changed) = (label, secret, kind, now);
                item.path()
            }
            None => {
                let number = next(items);
                items.push(Item { owner: who.to_string(), refused: Vec::new(), number, passing, label, attributes, secret, kind, created: now, changed: now });
                items[items.len() - 1].path()
            }
        };
        if !passing {
            self.keep()?;
        }
        Ok(Body::default().path(&path).path(NONE))
    }

    fn property(&mut self, who: &str, of: Of, member: &str, body: &[Value], now: u64) -> Answer {
        match (member, body) {
            ("Get", [_, Value::Str(name)]) => {
                let all = self.properties(who, &of);
                let (_, kind, value) = all.into_iter().find(|(known, _, _)| known == name).ok_or(INVALID)?;
                Ok(Body::default().with("v", |out| variant(out, kind, |out| value.write(out))))
            }
            ("GetAll", _) => {
                let all = self.properties(who, &of);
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

    fn properties(&mut self, who: &str, of: &Of) -> Vec<(&'static str, &'static str, Known)> {
        match *of {
            Of::Service => vec![("Collections", "ao", Known::Names(vec![LOGIN.into(), PASSING.into()]))],
            Of::Collection { passing } => {
                let items = self.items().iter().filter(|item| item.owner == who && item.passing == passing);
                let (paths, times): (Vec<String>, Vec<(u64, u64)>) = items.map(|item| (item.path(), (item.created, item.changed))).unzip();
                vec![
                    ("Items", "ao", Known::Names(paths)),
                    ("Label", "s", Known::Text(if passing { "session" } else { "Login" }.into())),
                    ("Locked", "b", Known::No),
                    ("Created", "t", Known::Time(times.iter().map(|t| t.0).min().unwrap_or(0))),
                    ("Modified", "t", Known::Time(times.iter().map(|t| t.1).max().unwrap_or(0))),
                ]
            }
            Of::Locked(at) => {
                let number = self.items()[at].number;
                let wanted = self.asked_about(who, number).unwrap_or_default().to_vec();
                vec![
                    ("Locked", "b", Known::Yes),
                    ("Type", "s", Known::Text(schema_in(&wanted))),
                    ("Attributes", "a{ss}", Known::Pairs(wanted)),
                    ("Label", "s", Known::Text(String::new())),
                    ("Created", "t", Known::Time(0)),
                    ("Modified", "t", Known::Time(0)),
                ]
            }
            Of::Prompt(_) => Vec::new(),
            Of::Item(at) => {
                let item = &self.items()[at];
                vec![
                    ("Locked", "b", Known::No),
                    ("Attributes", "a{ss}", Known::Pairs(item.attributes.clone())),
                    ("Label", "s", Known::Text(item.label.clone())),
                    ("Type", "s", Known::Text(schema_in(&item.attributes))),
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
    Yes,
    Time(u64),
    Text(String),
    Names(Vec<String>),
    Pairs(Vec<(String, String)>),
}

impl Known {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Known::No => crate::body::number(out, 0),
            Known::Yes => crate::body::number(out, 1),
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

/// The type of an item with these.
fn schema_in(attributes: &[(String, String)]) -> String {
    let schema = attributes.iter().find(|(name, _)| name == "xdg:schema").map(|(_, value)| value.clone());
    schema.unwrap_or_else(|| "org.freedesktop.Secret.Generic".into())
}

/// A number no item has.
fn next(items: &[Item]) -> u64 {
    items.iter().map(|item| item.number).max().unwrap_or(0) + 1
}

/// The secret in an `(oayays)`, and what it is.
fn secret_of(parts: &[Value]) -> Option<(Vec<u8>, String)> {
    let [_, _, Value::List(secret), Value::Str(kind)] = parts else {
        return None;
    };
    let secret = secret.iter().map(|b| if let Value::Int(b) = b { *b as u8 } else { 0 }).collect();
    Some((secret, kind.clone()))
}

/// Names Chromium's kind keep their key under that are not the last part of
/// the app's id.
const CALLED: [(&str, &[&str]); 5] = [
    ("chrome", &["google-chrome", "com.google.Chrome"]),
    ("chromium", &["chromium-browser", "org.chromium.Chromium"]),
    ("brave", &["brave-browser", "com.brave.Browser"]),
    ("code", &["code", "com.visualstudio.code"]),
    ("microsoft-edge", &["microsoft-edge", "com.microsoft.Edge"]),
];

/// Whether an item of the old file, which had no owner, is `who`'s for
/// certain: it names the app, and no other app installed (`all`) has that
/// name. An entry in the person's home (`home.`) is any app's to write, and
/// has none of them.
fn surely(attributes: &[(String, String)], who: &str, all: &[String]) -> bool {
    let Some(id) = who.strip_prefix("linux.") else {
        return false;
    };
    let value = |name: &str| attributes.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str());
    let same = |id: &str| {
        let last = if id.matches('.').count() >= 2 { id.rsplit('.').next().unwrap_or(id) } else { id };
        let named = value("application").is_some_and(|name| {
            !name.is_empty()
                && match CALLED.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
                    Some((_, ids)) => ids.contains(&id),
                    None => name.eq_ignore_ascii_case(last) || name.eq_ignore_ascii_case(id),
                }
        });
        // GNOME's apps: org.gnome.Epiphany's "org.gnome.Epiphany.Form".
        let schema = value("xdg:schema").is_some_and(|schema| {
            id.matches('.').count() >= 2 && schema.strip_prefix(id).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        });
        named || schema
    };
    same(id) && all.iter().filter(|other| same(other)).all(|other| other == id)
}

/// Whose items the process at `bus` name `sender` may have: an app's by its
/// group. What the bus itself starts (GNOME's accounts) is in the bus's:
/// there it is the program, where that is the system's.
fn owner(bus: &mut Bus, sender: &str) -> Option<String> {
    use crate::apart::Who;
    let process = bus.process_of(sender)?;
    match crate::apart::who(&process) {
        Who::App(id) => Some(id),
        Who::Free => Some(String::new()),
        Who::Nobody => {
            let program = process.look(|pid| std::fs::read_link(format!("/proc/{pid}/exe")))?.ok()?;
            let about = std::fs::metadata(&program).ok()?;
            (about.uid() == 0 && about.mode() & 0o022 == 0).then(|| format!("bus.{}", program.display()))
        }
    }
}

pub fn watch() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let file = Path::new(&home).join(FILE);
    let mut keyring = Keyring::new(if crate::apart::known() { Place::Init } else { Place::File(file) });
    let _ = std::thread::Builder::new().name("secrets".into()).stack_size(256 << 10).spawn(move || {
        if keyring.place.apart() {
            // What an older version left is taken in before any app asks.
            let _ = keyring.open();
        }
        if let Err(e) = Bus::soon().and_then(|bus| serve(bus, keyring)) {
            eprintln!("saule-wayland: apps have nowhere to keep passwords: {e}");
        }
    });
}

fn serve(mut bus: Bus, mut keyring: Keyring) -> Result<(), String> {
    bus.own(NAME)?;
    let (says, hears) = old::line().map_err(|error| error.to_string())?;
    loop {
        keyring.go_on(&mut bus, &says)?;
        if let Some((who, word)) = old::next(&bus, &hears) {
            keyring.answered(&who, &word);
            continue;
        }
        let message = bus.read()?;
        if message.kind == 1 {
            answer(&mut bus, &mut keyring, &message)?;
        }
    }
}

fn answer(bus: &mut Bus, keyring: &mut Keyring, message: &Message) -> Result<(), String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let Some(who) = owner(bus, &message.sender) else {
        return bus.refuse(message, DENIED);
    };
    if who.starts_with("linux.") && !keyring.tried.contains(&who) && keyring.open().is_ok() {
        keyring.tried.push(who.clone());
        let all = crate::apps::entries();
        let all: Vec<String> = all.iter().map(|app| crate::apps::known_as(app, &all).to_string()).collect();
        keyring.claim(&who, &all);
    }
    keyring.caller = message.sender.clone();
    match keyring.called(&who, &message.path, &message.iface, &message.member, &message.body, now) {
        Ok(body) => bus.reply(message, &body.signature, &body.bytes),
        Err(error) => bus.refuse(message, error),
    }
}

#[path = "old_secrets.rs"]
mod old;

#[cfg(test)]
#[path = "secrets_tests.rs"]
mod tests;

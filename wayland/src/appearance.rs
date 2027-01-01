//! The look by the desktop portal: light or dark, the accent, Reduce Motion
//! and Increase Contrast, as GTK 4, libadwaita, Flatpak's apps, Firefox and
//! Electron ask for them, and hear of a change.
//!
//! GTK's own half of the portal knows no accent and no reduced motion, and
//! takes the contrast from the one of GNOME's settings that GTK must not
//! see on (`look.rs`). So the portal asks here first, and GTK's for the
//! rest (`rootfs/etc/xdg-desktop-portal/saule-portals.conf`).
//!
//! The portal comes with Flatpak, not with an app of Ubuntu's alone, and
//! GTK 4 asks nobody else: without it an app was light in a dark system,
//! with GNOME's own buttons. Where none is installed its settings are
//! answered here by its name, and nothing else of it: an app that asks for
//! the rest hears that it is not there, as it would without.
//!
//! A thread answers, from the first Linux app on, waiting on the bus alone.

use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, Once};
use std::time::Duration;

use crate::body::{array, number, variant, Body};
use crate::look::{Look, Setting};
use crate::media::{pad, put_str, Bus, Message, Value};
use crate::wake::Bell;

const NAME: &str = "org.freedesktop.impl.portal.desktop.saule";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.impl.portal.Settings";
const APPEARANCE: &str = "org.freedesktop.appearance";

/// The portal's own, which apps ask.
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const ASKED: &str = "org.freedesktop.portal.Settings";

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

static LOOK: Mutex<Option<Look>> = Mutex::new(None);
static BELL: Bell = Bell::new();

/// What the portal says from now on: to the apps open too. The first time
/// it is waited for: the app about to open asks once.
pub fn say(look: &Look) {
    static STARTED: Once = Once::new();
    if let Ok(mut now) = LOOK.lock() {
        *now = Some(look.clone());
    }
    BELL.ring();
    STARTED.call_once(|| {
        let (ready, waited) = mpsc::channel();
        let _ = std::thread::Builder::new().name("appearance".into()).stack_size(256 << 10).spawn(move || {
            if let Err(e) = Bus::session().and_then(|bus| serve(bus, ready)) {
                eprintln!("saule-wayland: the portal does not know the look: {e}");
            }
        });
        let _ = waited.recv_timeout(Duration::from_secs(1));
    });
}

fn look() -> Look {
    LOOK.lock().ok().and_then(|look| look.clone()).unwrap_or_default()
}

/// A setting as the portal has it: its name, its type and its value.
#[derive(Clone, Debug, PartialEq)]
struct Said {
    key: &'static str,
    kind: &'static str,
    bytes: Vec<u8>,
}

impl Said {
    fn of(key: &'static str, value: Setting) -> Said {
        let (kind, bytes) = match value {
            Setting::Str(text) => {
                let mut bytes = Vec::new();
                put_str(&mut bytes, &text);
                ("s", bytes)
            }
            Setting::Float(n) => ("d", n.to_le_bytes().to_vec()),
            Setting::Bool(on) => ("b", u32::from(on).to_le_bytes().to_vec()),
            Setting::Int(n) => ("i", n.to_le_bytes().to_vec()),
        };
        Said { key, kind, bytes }
    }

    fn write(&self, out: &mut Vec<u8>) {
        variant(out, self.kind, |out| {
            pad(out, if matches!(self.kind, "u" | "b" | "i" | "s") { 4 } else { 8 });
            out.extend_from_slice(&self.bytes);
        });
    }
}

/// What GTK 4 supposes of a setting its portal does not name is not what it
/// does without a portal: an input method that never asks for the keyboard
/// on the screen, icons of a theme that is not there, and a caret that
/// blinks for an hour, each time waking the app and the screen.
fn unsaid() -> Vec<(String, &'static str, Setting)> {
    let (interface, text) = ("org.gnome.desktop.interface", |text: &str| Setting::Str(text.into()));
    vec![
        (interface.into(), "gtk-im-module", text("")),
        (interface.into(), "icon-theme", text("Adwaita")),
        // Saule's, or the person's own (`cursors.rs`).
        (interface.into(), "cursor-theme", text("default")),
        (interface.into(), "cursor-blink-timeout", Setting::Int(10)),
    ]
}

/// Settings of one group, called by its name.
type Group = (String, Vec<Said>);

/// The look's settings: the portal's own group first, and GNOME's, which
/// GTK 4 has its theme, its font and its buttons from.
fn settings(look: &Look) -> Vec<Group> {
    let number = |key, n: u32| Said { key, kind: "u", bytes: n.to_le_bytes().to_vec() };
    let accent = look.accent.iter().flat_map(|c| (f64::from(*c) / 255.0).to_le_bytes()).collect();
    let own = vec![
        number("color-scheme", if look.dark { 1 } else { 2 }),
        Said { key: "accent-color", kind: "(ddd)", bytes: accent },
        number("contrast", look.contrast.into()),
        number("reduced-motion", look.still.into()),
    ];
    let mut groups = vec![(APPEARANCE.to_string(), own)];
    for (group, key, value) in crate::look::grouped(look).into_iter().chain(unsaid()) {
        let said = Said::of(key, value);
        match groups.iter_mut().find(|(name, _)| *name == group) {
            Some((_, all)) => all.push(said),
            None => groups.push((group, vec![said])),
        }
    }
    groups
}

/// Whether `wanted`, the groups asked for, has `group`: all where none is
/// named, one by its name, or several by how they begin (`org.gnome.*`).
fn asked_for(group: &str, wanted: &[Value]) -> bool {
    let named = |name: &str| match name.strip_suffix('*') {
        Some(start) => group.starts_with(start),
        None => name.is_empty() || name == group,
    };
    wanted.is_empty() || wanted.iter().filter_map(Value::str).any(named)
}

/// What a call of `iface` is answered with: nothing where it asks for
/// something not known here, which the portal then asks GTK's.
fn answer(groups: &[Group], iface: &str, member: &str, asked: &[Value]) -> Option<Body> {
    // The portal itself is asked here for its own group alone.
    let (ours, version) = match (iface, asked.first()) {
        (SETTINGS, _) => (&groups[..1], 1),
        (PROPERTIES, Some(Value::Str(of))) if of == SETTINGS => (&groups[..1], 1),
        (ASKED, _) => (groups, 2),
        (PROPERTIES, Some(Value::Str(of))) if of == ASKED => (groups, 2),
        _ => return None,
    };
    match (member, asked) {
        ("Read" | "ReadOne", [Value::Str(group), Value::Str(key)]) => {
            let (_, all) = ours.iter().find(|(name, _)| name == group)?;
            let said = all.iter().find(|said| said.key == key)?;
            // Of the portal it is a value in a value, the mistake that
            // `ReadOne` was made for.
            let twice = iface == ASKED && member == "Read";
            Some(Body::default().with("v", |out| match twice {
                true => variant(out, "v", |out| said.write(out)),
                false => said.write(out),
            }))
        }
        ("ReadAll", [Value::List(wanted)]) => Some(Body::default().with("a{sa{sv}}", |out| {
            array(out, 8, |out| {
                for (group, all) in ours.iter().filter(|(group, _)| asked_for(group, wanted)) {
                    pad(out, 8);
                    put_str(out, group);
                    array(out, 8, |out| {
                        for said in all {
                            pad(out, 8);
                            put_str(out, said.key);
                            said.write(out);
                        }
                    });
                }
            });
        })),
        ("Get", [_, Value::Str(name)]) if name == "version" => {
            Some(Body::default().with("v", |out| variant(out, "u", |out| number(out, version))))
        }
        ("GetAll", _) => Some(Body::default().with("a{sv}", |out| {
            array(out, 8, |out| {
                put_str(out, "version");
                variant(out, "u", |out| number(out, version));
            });
        })),
        _ => None,
    }
}

/// Whether a portal is installed: a file says how it is started, where the
/// bus looks for them.
fn installed() -> bool {
    let named = |name: &str, under: &str| std::env::var_os(name).map(|folder| PathBuf::from(folder).join(under));
    let own = [named("XDG_RUNTIME_DIR", ""), named("XDG_DATA_HOME", ""), named("HOME", ".local/share")];
    let all = ["/usr/local/share", "/usr/share"].map(|folder| Some(PathBuf::from(folder)));
    own.into_iter().chain(all).flatten().any(|folder| folder.join("dbus-1/services").join(format!("{PORTAL}.service")).exists())
}

/// A folder in `runtime` where the bus finds the portal's name too. GTK 4
/// looks through the names the bus can start, and asks no portal that is
/// not one of them, though it be there.
pub fn named_in(runtime: &Path) -> PathBuf {
    let folder = runtime.join("saule-services");
    // Started only where the bridge does not have the name: before the first
    // app. There is none then, as there is none without this.
    let said = format!("[D-BUS Service]\nName={PORTAL}\nExec=/bin/false\n");
    let _ = std::fs::create_dir_all(&folder);
    if let Err(e) = std::fs::write(folder.join(format!("{PORTAL}.service")), said) {
        eprintln!("saule-wayland: GTK 4 will not see the look: {e}");
    }
    folder
}

/// Be the portal where none is installed, and no longer once one is: looked
/// at as an app opens, the first of Flatpak's having brought it.
fn stand_in(bus: &mut Bus, standing: &mut bool) -> Result<(), String> {
    let installed = installed();
    if installed && *standing {
        // The bus keeps the first it found of a name: ours goes, or the one
        // installed is not started until the computer is.
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            let _ = std::fs::remove_file(PathBuf::from(runtime).join("saule-services").join(format!("{PORTAL}.service")));
        }
        let it = "org.freedesktop.DBus";
        bus.call(it, "/org/freedesktop/DBus", it, "ReloadConfig", &[])?;
        bus.disown(PORTAL)?;
        *standing = false;
    } else if !installed && !*standing {
        *standing = bus.own(PORTAL).is_ok();
    }
    Ok(())
}

fn serve(mut bus: Bus, ready: mpsc::Sender<()>) -> Result<(), String> {
    bus.own(NAME)?;
    let mut standing = false;
    stand_in(&mut bus, &mut standing)?;
    let _ = ready.send(());
    let mut told = settings(&look());
    loop {
        if !bus.has_kept() {
            let mut fds = vec![bus.as_raw_fd(), BELL.fd()];
            crate::notices::wait(&mut fds);
            if fds.contains(&BELL.fd()) {
                BELL.heard();
                stand_in(&mut bus, &mut standing)?;
                let now = settings(&look());
                for (at, ((group, all), (_, before))) in now.iter().zip(&told).enumerate() {
                    for (said, _) in all.iter().zip(before).filter(|(said, before)| said != before) {
                        let body = Body::default().string(group).string(said.key).with("v", |out| said.write(out));
                        if at == 0 {
                            bus.signal(None, PATH, SETTINGS, "SettingChanged", &body)?;
                        }
                        if standing {
                            bus.signal(None, PATH, ASKED, "SettingChanged", &body)?;
                        }
                    }
                }
                told = now;
            }
            if !fds.contains(&bus.as_raw_fd()) {
                continue;
            }
        }
        let message: Message = bus.read()?;
        if message.kind != 1 {
            continue;
        }
        match answer(&told, &message.iface, &message.member, &message.body) {
            Some(body) => bus.reply(&message, &body.signature, &body.bytes)?,
            None if [SETTINGS, ASKED].contains(&message.iface.as_str()) => {
                bus.refuse(&message, "org.freedesktop.portal.Error.NotFound")?
            }
            None => bus.refuse(&message, "org.freedesktop.DBus.Error.UnknownMethod")?,
        }
    }
}

#[cfg(test)]
#[path = "appearance_tests.rs"]
mod tests;

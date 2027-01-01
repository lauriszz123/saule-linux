//! The volume.
//!
//! A sound card has a control device beside the ones sound is played
//! through (`/dev/snd/controlC0`), with a list of named dials and switches:
//! "Master Playback Volume", "Master Playback Switch", and so on, which
//! vary with the card. This finds the dial that sets how loud the card
//! plays, and its switch, and turns them when asked. It speaks to the
//! device with the kernel's own `ioctl`s: no ALSA library is in the image
//! for anything but playing.
//!
//! How it stands, in `sound`:
//!
//!   card 0|1       whether there is a card with a volume at all
//!   volume 0..100  of the output played through
//!   muted 0|1
//!   output  ID  CHOSEN 0|1  NAME  KIND   each output to choose from (tabs
//!                  between): ID `card:N` or `bt:ADDRESS`, KIND speaker,
//!                  headphones, usb or bluetooth
//!
//! The volume chosen is kept on the data disk (`/data/system/sound`) and
//! put back when the machine starts: a card wakes up silent, or at
//! whatever its maker liked. A Bluetooth device's is kept beside it, one
//! for each.
//!
//! Where the sound goes: programs play into the loopback card (a kernel
//! patch has it card 7), mixed, and the one forwarding here (`alsaloop`)
//! sends what comes out of it to the output chosen: the card, or a
//! Bluetooth speaker or headphones through BlueALSA. Another output
//! chosen is the forwarding started again to it, so a program already
//! playing (a video in Web) goes on there, as it does on an iPad; a
//! program's own sound library is read once, as it starts, and could
//! not be told. Without the loopback card, programs play to the card
//! chosen, as they start.
//!
//! While the screen is recorded with the computer's sound
//! (`record-sound 1`), what comes out of the loopback is shared between
//! the forwarding and the recorder (`saule_heard`), and `sound` says so
//! (`recorded 1`); the sound breaks off for a moment as that begins and
//! ends. At any other time the forwarding reads the card itself, which
//! is less work.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::files;
use crate::routes::{self, Routes, Setting};

/// Where the volume is kept across restarts.
const KEPT: &str = "/data/system/sound";

/// What sends the loopback card's sound on (alsa-utils), and BlueALSA's
/// client, which turns a Bluetooth device's volume.
const FORWARD: &str = "/usr/bin/alsaloop";
const AUDIO_CLIENT: &str = "/usr/bin/bluealsa-cli";

/// How far behind the forwarding plays, in microseconds: to a card, as
/// little as a slow processor busy decoding a video keeps up with without
/// crackling; to a Bluetooth device, which is late by more than that on
/// its own, a fifth of a second.
const CARD_LATENCY: &str = "100000";
const SPEAKER_LATENCY: &str = "200000";

/// What a Bluetooth device plays at the first time.
const FIRST_SPEAKER_VOLUME: u8 = 50;

/// The volume a machine that has never been told plays at.
const FIRST_VOLUME: u8 = 60;

/// The dial that is the volume, in the order looked for: the one that
/// sets everything the card plays, then what stands in for it on cards
/// without one.
const VOLUMES: [&str; 5] = ["Master", "PCM", "Speaker", "Headphone", "Line Out"];

/// A microphone's dial, in the order looked for: the card's one dial for
/// what it records, then the microphone's own.
const INPUTS: [&str; 4] = ["Capture", "Mic", "Internal Mic", "Digital"];

/// Where the sound library is told which card plays: programs started
/// after an output is chosen play through it.
const LIBRARY: &str = "/etc/asound.conf";

/// What plays behind the volume: turned all the way up and on, so that
/// the one dial is what decides.
const BEHIND: [&str; 6] = [
    "PCM",
    "Speaker",
    "Headphone",
    "Front",
    "Line Out",
    "Bass Speaker",
];

// ---------------------------------------------------------------------------
// The kernel's structures (<sound/asound.h>), as they are on 64-bit Linux
// ---------------------------------------------------------------------------

/// A dial's or a switch's name on the card.
#[repr(C)]
#[derive(Clone, Copy)]
struct ElemId {
    numid: u32,
    iface: i32,
    device: u32,
    subdevice: u32,
    name: [u8; 44],
    index: u32,
}

#[repr(C)]
struct ElemList {
    offset: u32,
    space: u32,
    used: u32,
    count: u32,
    pids: *mut ElemId,
    reserved: [u8; 50],
}

#[repr(C)]
struct ElemInfo {
    id: ElemId,
    kind: i32,
    access: u32,
    count: u32,
    owner: i32,
    /// For a dial: its least and greatest value and its step, as `long`s.
    value: [i64; 16],
    reserved: [u8; 64],
}

#[repr(C)]
struct ElemValue {
    id: ElemId,
    indirect: u32,
    /// One value a channel, as `long`s.
    value: [i64; 128],
    reserved: [u8; 128],
}

/// `_IOWR('U', nr, size)`. The C library's type for a request is a
/// different width on glibc and musl; the number is the same 32 bits.
const fn iowr(nr: u64, size: usize) -> libc::Ioctl {
    ((3u64 << 30) | ((size as u64) << 16) | (0x55 << 8) | nr) as libc::Ioctl
}

const ELEM_LIST: libc::Ioctl = iowr(0x10, std::mem::size_of::<ElemList>());
const ELEM_INFO: libc::Ioctl = iowr(0x11, std::mem::size_of::<ElemInfo>());
const ELEM_READ: libc::Ioctl = iowr(0x12, std::mem::size_of::<ElemValue>());
const ELEM_WRITE: libc::Ioctl = iowr(0x13, std::mem::size_of::<ElemValue>());
/// A dial's decibel scale: `struct snd_ctl_tlv` is its number and the
/// room after it (two `unsigned int`s), the scale following.
const TLV_READ: libc::Ioctl = iowr(0x1a, 8);

/// The kinds of decibel scale (`<sound/tlv.h>`): steps of the same size
/// from a least value, or a least and a greatest value with the steps
/// even between them (the second also silent at its least).
const TLV_DB_SCALE: u32 = 1;
const TLV_DB_MINMAX: u32 = 4;
const TLV_DB_MINMAX_MUTE: u32 = 5;

/// The kind of control a mixer's dials and switches are, and the kind
/// that says what is plugged into the card's sockets.
const IFACE_MIXER: i32 = 2;
const IFACE_CARD: i32 = 0;

/// A control that is a choice between named items (a multiplexer).
const TYPE_ENUMERATED: i32 = 3;

// ---------------------------------------------------------------------------
// A card's mixer
// ---------------------------------------------------------------------------

/// A dial or a switch: its name on the card, and for a dial its range.
#[derive(Clone, Copy)]
struct Elem {
    id: ElemId,
    kind: i32,
    min: i64,
    max: i64,
    channels: usize,
    /// For a dial whose card says so: the decibels at its least value and
    /// of each step, in hundredths of a decibel.
    scale: Option<Scale>,
}

/// A dial's decibels: at its least value, and of each step up (both in
/// hundredths of a decibel).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Scale {
    least: i64,
    step: i64,
}

impl Scale {
    fn decibels(&self, raw: i64, min: i64) -> f64 {
        (self.least + (raw - min) * self.step) as f64 / 100.0
    }

    /// The value nearest `decibels`, within `min` to `max`.
    fn raw(&self, decibels: f64, min: i64, max: i64) -> i64 {
        if self.step <= 0 {
            return max;
        }
        let steps = ((decibels * 100.0 - self.least as f64) / self.step as f64).round() as i64;
        (min + steps).clamp(min, max)
    }
}

struct Mixer {
    /// Which of the machine's cards: the N of `/dev/snd/controlCN`.
    index: u32,
    card: File,
    volume: Elem,
    /// The switch that goes with the volume, where the card has one.
    switch: Option<Elem>,
    /// The microphone's dial and switch, where the card records.
    capture: Option<Elem>,
    capture_switch: Option<Elem>,
    /// What says whether headphones are in their socket.
    jack: Option<Elem>,
    /// How its sound is led, for a card that needs telling (`routes`),
    /// and whether it was last led to the headphones.
    routes: Option<Routes>,
    routed_to_headphones: Option<bool>,
    /// The value the volume was last set to here, and the volume that was.
    set: std::cell::Cell<Option<(i64, u8)>>,
}

fn name_of(id: &ElemId) -> String {
    let end = id
        .name
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(id.name.len());
    String::from_utf8_lossy(&id.name[..end]).into_owned()
}

impl Mixer {
    /// The card chosen, if it is there and has a volume; else the first
    /// card that has.
    fn open(chosen: Option<u32>) -> Option<Mixer> {
        chosen
            .and_then(Mixer::of)
            .or_else(|| (0..8).find_map(Mixer::of))
    }

    fn of(index: u32) -> Option<Mixer> {
        let file = File::options()
            .read(true)
            .write(true)
            .open(format!("/dev/snd/controlC{index}"))
            .ok()?;
        let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
        let routes = card_kinds(&cards)
            .into_iter()
            .filter(|(number, _)| *number == index)
            .find_map(|(_, kind)| routes::of(&kind));
        Mixer::on(file, index, routes)
    }

    fn on(card: File, index: u32, routes: Option<Routes>) -> Option<Mixer> {
        let elems = elems(&card);
        let find = |name: String| {
            elems
                .iter()
                .find(|id| id.iface == IFACE_MIXER && name_of(id) == name)
                .and_then(|id| info(&card, *id))
        };

        // A card that plays nothing until told: told, before its dials
        // are looked at.
        if let Some(routes) = &routes {
            set_all(&card, &elems, &routes.start);
            set_all(&card, &elems, &routes.microphone);
        }

        let chosen = routes.as_ref().and_then(|routes| routes.volume.as_deref());
        // The dials known, else the first that turns playing up and down
        // at all: USB headsets and sound cards name theirs as they like
        // (`Headset`, `Audio Output Volume Control`, the maker's name).
        let (volume, switch) = chosen
            .into_iter()
            .chain(VOLUMES)
            .map(str::to_string)
            .chain(elems.iter().filter(|id| id.iface == IFACE_MIXER).filter_map(|id| {
                name_of(id).strip_suffix(" Playback Volume").map(str::to_string)
            }))
            .find_map(|dial| {
                let volume = find(format!("{dial} Playback Volume"))?;
                Some((volume, find(format!("{dial} Playback Switch"))))
            })?;

        // Everything behind the volume: up and on. Not on a card whose
        // settings say how each is set (`routes`): turned all the way up,
        // the RT5640's speaker amplifier was at +12 dB where its file has
        // +6, and the sound clipped with the volume at the top.
        let behind: &[&str] = if routes.is_some() { &[] } else { &BEHIND };
        for dial in behind {
            for (suffix, full) in [("Volume", true), ("Switch", false)] {
                let Some(elem) = find(format!("{dial} Playback {suffix}")) else {
                    continue;
                };
                if name_of(&elem.id) == name_of(&volume.id) {
                    continue;
                }
                // Up to 0 dB, not past it, where the card says.
                let value = if full { unity(&elem) } else { 1 };
                write(&card, &elem, value);
            }
        }

        let (capture, capture_switch) = INPUTS
            .iter()
            .find_map(|dial| {
                let volume = find(format!("{dial} Capture Volume"))
                    .or_else(|| find(format!("{dial} Volume")).filter(|_| *dial == "Capture"))?;
                let switch = find(format!("{dial} Capture Switch"))
                    .or_else(|| find(format!("{dial} Switch")).filter(|_| *dial == "Capture"));
                Some((Some(volume), switch))
            })
            .unwrap_or((None, None));
        let jack = elems
            .iter()
            .find(|id| {
                let name = name_of(id);
                id.iface == IFACE_CARD && name.starts_with("Headphone") && name.ends_with("Jack")
            })
            .and_then(|id| info(&card, *id));

        let mut mixer = Mixer {
            index,
            card,
            volume,
            switch,
            capture,
            capture_switch,
            jack,
            routes,
            routed_to_headphones: None,
            set: std::cell::Cell::new(None),
        };
        mixer.follow_socket();
        Some(mixer)
    }

    /// Lead the sound to the headphones while they are plugged in, and to
    /// the speaker while not, on a card that is told where (`routes`).
    fn follow_socket(&mut self) {
        let Some(routes) = &self.routes else {
            return;
        };
        let headphones = self.headphones().unwrap_or(false);
        if self.routed_to_headphones == Some(headphones) {
            return;
        }
        set_all(&self.card, &elems(&self.card), &routes.playing_through(headphones));
        self.routed_to_headphones = Some(headphones);
    }

    /// The microphone's level and whether it is off; `None` on a card
    /// that doesn't record.
    fn input(&self) -> Option<(u8, bool)> {
        let dial = self.capture.as_ref()?;
        let raw = read(&self.card, dial).unwrap_or(dial.min);
        let muted = self
            .capture_switch
            .as_ref()
            .is_some_and(|switch| read(&self.card, switch).unwrap_or(1) == 0);
        Some((percent_of(raw, dial.min, dial.max), muted))
    }

    fn set_input(&self, percent: u8) {
        if let Some(dial) = &self.capture {
            write(&self.card, dial, raw_of(percent, dial.min, dial.max));
        }
    }

    fn set_input_muted(&self, muted: bool) {
        if let Some(switch) = &self.capture_switch {
            write(&self.card, switch, i64::from(!muted));
        }
    }

    /// Whether headphones are plugged in; `None` where the card doesn't
    /// say.
    fn headphones(&self) -> Option<bool> {
        let jack = self.jack.as_ref()?;
        Some(read(&self.card, jack).unwrap_or(0) != 0)
    }

    fn volume(&self) -> u8 {
        let raw = read(&self.card, &self.volume).unwrap_or(self.volume.min);
        // Set here: the volume it was set to, which a dial's steps may not
        // give back exactly.
        if let Some((set, percent)) = self.set.get() {
            if set == raw {
                return percent;
            }
        }
        percent_for(raw, &self.volume)
    }

    fn set_volume(&self, percent: u8) {
        let raw = raw_for(percent, &self.volume);
        write(&self.card, &self.volume, raw);
        self.set.set(Some((raw, percent)));
    }

    /// Whether the card's own switch says it is silent; `None` on a card
    /// without one, where silence is the volume at nothing.
    fn muted(&self) -> Option<bool> {
        let switch = self.switch.as_ref()?;
        Some(read(&self.card, switch).unwrap_or(1) == 0)
    }

    fn set_muted(&self, muted: bool) {
        if let Some(switch) = &self.switch {
            write(&self.card, switch, i64::from(!muted));
        }
    }
}

/// Every dial and switch the card has.
fn elems(card: &File) -> Vec<ElemId> {
    // SAFETY: zeroed is a valid value of these plain structures, and each
    // ioctl writes within the structure it is given (and, for the second,
    // within the `space` entries `pids` points to).
    unsafe {
        let mut list: ElemList = std::mem::zeroed();
        if libc::ioctl(card.as_raw_fd(), ELEM_LIST, &mut list) != 0 {
            return Vec::new();
        }
        let mut ids: Vec<ElemId> = vec![std::mem::zeroed(); list.count as usize];
        list.space = list.count;
        list.pids = ids.as_mut_ptr();
        if libc::ioctl(card.as_raw_fd(), ELEM_LIST, &mut list) != 0 {
            return Vec::new();
        }
        ids.truncate(list.used as usize);
        ids
    }
}

fn info(card: &File, id: ElemId) -> Option<Elem> {
    // SAFETY: as above.
    unsafe {
        let mut info: ElemInfo = std::mem::zeroed();
        info.id = id;
        if libc::ioctl(card.as_raw_fd(), ELEM_INFO, &mut info) != 0 {
            return None;
        }
        Some(Elem {
            id: info.id,
            kind: info.kind,
            min: info.value[0],
            max: info.value[1],
            channels: (info.count as usize).clamp(1, 128),
            scale: scale_of(card, &info.id, info.value[0], info.value[1]),
        })
    }
}

/// A dial's decibel scale, if the card has one for it that is even
/// steps (`TLV_DB_SCALE`, `TLV_DB_MINMAX`); `None` for others (a dial
/// made of ranges, a switch).
fn scale_of(card: &File, id: &ElemId, min: i64, max: i64) -> Option<Scale> {
    let mut buffer = [0u32; 66];
    buffer[0] = id.numid;
    buffer[1] = (64 * 4) as u32;
    // SAFETY: the kernel writes at most `buffer[1]` bytes after the two
    // numbers at the start, which is the room the buffer has.
    let done = unsafe { libc::ioctl(card.as_raw_fd(), TLV_READ, buffer.as_mut_ptr()) };
    if done != 0 {
        return None;
    }
    scale_from(&buffer[2..], min, max)
}

fn scale_from(tlv: &[u32], min: i64, max: i64) -> Option<Scale> {
    let kind = *tlv.first()?;
    let length = *tlv.get(1)? as usize;
    if length < 8 {
        return None;
    }
    let first = *tlv.get(2)? as i32 as i64;
    let second = *tlv.get(3)?;
    match kind {
        TLV_DB_SCALE => Some(Scale { least: first, step: i64::from(second & 0xffff) }),
        TLV_DB_MINMAX | TLV_DB_MINMAX_MUTE if max > min => {
            let greatest = second as i32 as i64;
            Some(Scale { least: first, step: (greatest - first) / (max - min) })
        }
        _ => None,
    }
}

/// Where a volume of `percent` puts a dial with decibels: along a curve
/// that sounds even to the ear (the share cubed, as PulseAudio's), with
/// all of it at 0 dB, or the dial's top if that is lower; never over, so
/// a song recorded to the full never clips. A dial without decibels:
/// its share of its range.
fn raw_for(percent: u8, elem: &Elem) -> i64 {
    let Some(scale) = elem.scale else {
        return raw_of(percent, elem.min, elem.max);
    };
    if percent == 0 {
        return elem.min;
    }
    let top = scale.decibels(elem.max, elem.min).min(0.0);
    let share = f64::from(percent.min(100)) / 100.0;
    // Below the dial's least, as the lowest few are on a short dial: its
    // first step, still heard.
    scale.raw(top + 60.0 * share.log10(), elem.min, elem.max).max((elem.min + 1).min(elem.max))
}

/// The volume a dial with decibels is at: as `raw_for` puts it.
fn percent_for(raw: i64, elem: &Elem) -> u8 {
    let Some(scale) = elem.scale else {
        return percent_of(raw, elem.min, elem.max);
    };
    if raw <= elem.min {
        return 0;
    }
    let top = scale.decibels(elem.max, elem.min).min(0.0);
    let below = scale.decibels(raw, elem.min) - top;
    (100.0 * 10f64.powf(below.min(0.0) / 60.0)).round().clamp(0.0, 100.0) as u8
}

/// The value at 0 dB of a dial that goes over it, else its top: what a
/// dial behind the volume is set to.
fn unity(elem: &Elem) -> i64 {
    match elem.scale {
        Some(scale) if scale.decibels(elem.max, elem.min) > 0.0 => scale.raw(0.0, elem.min, elem.max),
        _ => elem.max,
    }
}

/// The first channel's value.
fn read(card: &File, elem: &Elem) -> Option<i64> {
    // SAFETY: as above.
    unsafe {
        let mut value: ElemValue = std::mem::zeroed();
        value.id = elem.id;
        if libc::ioctl(card.as_raw_fd(), ELEM_READ, &mut value) != 0 {
            return None;
        }
        Some(value.value[0])
    }
}

/// `to` on every channel.
fn write(card: &File, elem: &Elem, to: i64) {
    // SAFETY: as above.
    unsafe {
        let mut value: ElemValue = std::mem::zeroed();
        value.id = elem.id;
        for channel in value.value.iter_mut().take(elem.channels) {
            *channel = to;
        }
        libc::ioctl(card.as_raw_fd(), ELEM_WRITE, &mut value);
    }
}

/// The number of the item called `name` of a choice.
fn item_of(card: &File, elem: &Elem, name: &str) -> Option<u32> {
    // SAFETY: as above. The info's value is, for a choice, its number of
    // items, the item asked about and that item's name (64 bytes).
    unsafe {
        let mut info: ElemInfo = std::mem::zeroed();
        info.id = elem.id;
        if libc::ioctl(card.as_raw_fd(), ELEM_INFO, &mut info) != 0 {
            return None;
        }
        let items = *(info.value.as_ptr() as *const u32);
        for item in 0..items {
            info.id = elem.id;
            *(info.value.as_mut_ptr() as *mut u32).add(1) = item;
            if libc::ioctl(card.as_raw_fd(), ELEM_INFO, &mut info) != 0 {
                return None;
            }
            let bytes = std::slice::from_raw_parts((info.value.as_ptr() as *const u8).add(8), 64);
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            if &bytes[..end] == name.as_bytes() {
                return Some(item);
            }
        }
        None
    }
}

/// Item `item` of a choice, on every channel.
fn write_item(card: &File, elem: &Elem, item: u32) {
    // SAFETY: as above; a choice's values are `unsigned int`s.
    unsafe {
        let mut value: ElemValue = std::mem::zeroed();
        value.id = elem.id;
        let items = value.value.as_mut_ptr() as *mut u32;
        for channel in 0..elem.channels {
            *items.add(channel) = item;
        }
        libc::ioctl(card.as_raw_fd(), ELEM_WRITE, &mut value);
    }
}

/// Set each of `settings` that the card has (see `routes`).
fn set_all(card: &File, elems: &[ElemId], settings: &[Setting]) {
    for (name, value) in settings {
        let Some(elem) = elems
            .iter()
            .find(|id| id.iface == IFACE_MIXER && name_of(id) == *name)
            .and_then(|id| info(card, *id))
        else {
            continue;
        };
        if elem.kind == TYPE_ENUMERATED {
            if let Some(item) = item_of(card, &elem, value) {
                write_item(card, &elem, item);
            }
        } else if let Some(number) = routes::number(value, elem.min, elem.max) {
            write(card, &elem, number);
        }
    }
}

/// Every dial and switch of every card, with its value and range (and
/// for a dial with decibels, those too): for a report.
pub fn describe() -> String {
    use std::fmt::Write;
    let mut text = String::new();
    let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
    for (index, name) in card_names(&cards) {
        let Ok(card) = OpenOptions::new().read(true).open(format!("/dev/snd/controlC{index}")) else {
            continue;
        };
        let _ = writeln!(text, "card {index} {name}");
        for id in elems(&card) {
            let Some(elem) = info(&card, id) else {
                continue;
            };
            let value = read(&card, &elem).unwrap_or(0);
            let mut line = format!("  {} = {value} [{}..{}]", name_of(&id), elem.min, elem.max);
            if let Some(scale) = elem.scale {
                let _ = write!(
                    line,
                    " {:.2} dB ({:.2}..{:.2})",
                    scale.decibels(value, elem.min),
                    scale.decibels(elem.min, elem.min),
                    scale.decibels(elem.max, elem.min)
                );
            }
            let _ = writeln!(text, "{line}");
        }
        for stream in ["pcm0p", "pcm1p", "pcm2p"] {
            let params = fs::read_to_string(format!("/proc/asound/card{index}/{stream}/sub0/hw_params")).unwrap_or_default();
            if !params.trim().is_empty() && params.trim() != "closed" {
                let _ = writeln!(text, "  {stream} playing: {}", params.split_whitespace().collect::<Vec<_>>().join(" "));
                // How far ahead the player is (`avail_max` near the buffer's
                // size: it fell behind, and the sound broke up).
                let status = fs::read_to_string(format!("/proc/asound/card{index}/{stream}/sub0/status")).unwrap_or_default();
                let _ = writeln!(text, "  {stream} status: {}", status.split_whitespace().collect::<Vec<_>>().join(" "));
                let sw = fs::read_to_string(format!("/proc/asound/card{index}/{stream}/sub0/sw_params")).unwrap_or_default();
                let _ = writeln!(text, "  {stream} sw: {}", sw.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
    text
}

fn percent_of(raw: i64, min: i64, max: i64) -> u8 {
    if max <= min {
        return 0;
    }
    (((raw - min) * 100 + (max - min) / 2) / (max - min)).clamp(0, 100) as u8
}

fn raw_of(percent: u8, min: i64, max: i64) -> i64 {
    let percent = i64::from(percent.min(100));
    min + ((max - min) * percent + 50) / 100
}

// ---------------------------------------------------------------------------
// What the session asks of it
// ---------------------------------------------------------------------------

struct Stands {
    mixer: Option<Mixer>,
    /// The card's volume, and whether it is off.
    volume: u8,
    muted: bool,
    /// The card chosen to play through, or `None` for the first there is.
    chosen: Option<u32>,
    /// Every card that could be: its number and its name.
    outputs: Vec<(u32, String)>,
    /// The kernel's list of cards as last read: the outputs are worked
    /// out again when it changes.
    cards: String,
    /// The Bluetooth devices connected that play sound (`bluetooth.rs`),
    /// and the one chosen, if it is played to rather than the card.
    speakers: Vec<Speaker>,
    speaker: Option<String>,
    /// Each Bluetooth device's volume, by address, and whether it is off.
    speaker_volumes: HashMap<String, (u8, bool)>,
    /// The forwarding from the loopback card, and where it plays to.
    forward: Option<(Target, Child)>,
    /// Whether a recorder of the screen hears it too.
    recorded: bool,
}

/// A Bluetooth device that plays sound: its address, name and BlueALSA's
/// PCM for it (`/org/bluealsa/hci0/dev_…/a2dpsrc/sink`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Speaker {
    pub address: String,
    pub name: String,
    pub pcm: String,
}

/// Where the loopback card's sound is sent.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Target {
    Card(u32),
    Speaker(String),
}

#[derive(Clone)]
pub struct Sound(Arc<Mutex<Stands>>);

/// Find the card, put the kept volume back, and keep an eye on both: a
/// card may come later (USB), and its volume may be turned by other means.
pub fn start() -> Sound {
    let (volume, muted) = kept().unwrap_or((FIRST_VOLUME, false));
    let chosen = kept_card();
    let sound = Sound(Arc::new(Mutex::new(Stands {
        mixer: None,
        volume,
        muted,
        chosen,
        outputs: Vec::new(),
        cards: String::new(),
        speakers: Vec::new(),
        speaker: None,
        speaker_volumes: kept_speakers(),
        forward: None,
        recorded: false,
    })));
    if let Ok(mut stands) = sound.0.lock() {
        route(&mut stands);
    }

    let watching = sound.clone();
    std::thread::spawn(move || loop {
        watching.look();
        crate::pace::rest(Duration::from_secs(3));
    });
    sound
}

impl Sound {
    /// `volume N`, `mute 0|1`, `input N`, `input-mute 0|1`, `output ID`
    /// (`card:N`, `bt:ADDRESS`, or a card's bare number) or `record-sound
    /// 0|1`.
    pub fn ask(&self, word: &str, rest: &str) {
        let Ok(mut stands) = self.0.lock() else {
            return;
        };
        if word == "output" {
            choose(&mut stands, rest.trim());
            return;
        }
        if word == "record-sound" {
            let recorded = rest.trim() == "1";
            if recorded != stands.recorded {
                stands.recorded = recorded;
                // Started again, from the other place.
                if let Some((_, mut child)) = stands.forward.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                route(&mut stands);
            }
            say(&stands);
            return;
        }
        // Played to a Bluetooth device: the volume is its own.
        if let Some(address) = stands.speaker.clone() {
            let level = rest.trim().parse::<u8>();
            let (mut volume, mut muted) = speaker_volume(&stands, &address);
            match (word, level) {
                ("volume", Ok(level)) => {
                    volume = level.min(100);
                    if volume > 0 {
                        muted = false;
                    }
                }
                ("mute", Ok(level)) => muted = level != 0,
                _ => volume = u8::MAX,
            }
            if volume != u8::MAX {
                stands.speaker_volumes.insert(address.clone(), (volume, muted));
                apply_speaker(&stands, &address);
                keep(&stands);
                say(&stands);
                return;
            }
        }
        match (word, rest.trim().parse::<u8>()) {
            ("input", Ok(level)) => {
                if let Some(mixer) = &stands.mixer {
                    mixer.set_input(level.min(100));
                    if level > 0 {
                        mixer.set_input_muted(false);
                    }
                }
                say(&stands);
                return;
            }
            ("input-mute", Ok(muted)) => {
                if let Some(mixer) = &stands.mixer {
                    mixer.set_input_muted(muted != 0);
                }
                say(&stands);
                return;
            }
            ("volume", Ok(volume)) => {
                stands.volume = volume.min(100);
                // Turning it up is wanting to hear it.
                if stands.volume > 0 {
                    stands.muted = false;
                }
            }
            ("mute", Ok(muted)) => stands.muted = muted != 0,
            _ => return,
        }
        apply(&stands);
        keep(&stands);
        say(&stands);
    }

    /// The Bluetooth devices connected that play sound, as `bluetooth.rs`
    /// sees them. One newly connected is played to, as an iPad does; the
    /// one played to gone, the card is again.
    pub fn speakers(&self, now: Vec<Speaker>) {
        let Ok(mut stands) = self.0.lock() else {
            return;
        };
        if stands.speakers == now {
            return;
        }
        let new = now
            .iter()
            .find(|speaker| !stands.speakers.iter().any(|was| was.address == speaker.address))
            .map(|speaker| speaker.address.clone());
        stands.speakers = now;
        if new.is_some() {
            stands.speaker = new;
        } else if let Some(address) = &stands.speaker {
            if !stands.speakers.iter().any(|speaker| &speaker.address == address) {
                stands.speaker = None;
            }
        }
        route(&mut stands);
        if let Some(address) = stands.speaker.clone() {
            apply_speaker(&stands, &address);
        }
        say(&stands);
    }

    /// Find a card if there is none yet, and take in what the card says
    /// now.
    fn look(&self) {
        let Ok(mut stands) = self.0.lock() else {
            return;
        };
        // The forwarding ended (the device went, the card did): started
        // again, to where the sound goes now.
        route(&mut stands);
        // A card plugged in or pulled out: the outputs are listed anew,
        // and one that has gone is let go of.
        let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
        if cards != stands.cards {
            let had: Vec<u32> = stands.outputs.iter().map(|(index, _)| *index).collect();
            stands.outputs = outputs(&cards);
            // A USB headset or sound card plugged in plays from then, as
            // on a Mac (not one there as the system starts), but not a
            // game controller's socket (`controller_card`).
            let plugged = stands.outputs.iter().map(|(index, _)| *index).find(|index| {
                !had.contains(index)
                    && Path::new(&format!("/proc/asound/card{index}/usbid")).exists()
                    && !controller_card(Path::new("/sys/class/sound"), *index)
            });
            let gone = stands.mixer.as_ref().is_some_and(|mixer| {
                !stands
                    .outputs
                    .iter()
                    .any(|(index, _)| *index == mixer.index)
            });
            if gone {
                stands.mixer = None;
            }
            let first = stands.cards.is_empty();
            stands.cards = cards;
            if let (false, Some(card)) = (first, plugged) {
                choose(&mut stands, &format!("card:{card}"));
            }
        }
        if stands.mixer.is_none() {
            stands.mixer = Mixer::open(stands.chosen);
            // A card just found plays as was chosen, not as it woke.
            apply(&stands);
        } else {
            if let Some(mixer) = &mut stands.mixer {
                mixer.follow_socket();
            }
            let Some(mixer) = &stands.mixer else {
                return;
            };
            let muted = mixer.muted();
            // With no switch, silence is the volume at nothing: what the
            // card says then is not the volume to go back to.
            if muted.is_some() || !stands.muted {
                stands.volume = mixer.volume();
            }
            if let Some(muted) = muted {
                stands.muted = muted;
            }
        }
        say(&stands);
    }
}

/// Whether USB sound card `index` is a game controller's (a DualShock 4's
/// or a DualSense's headset socket): the USB device it is part of is also
/// a joystick (`js*`, under /sys). Plugged in to play, not to listen
/// through: the sound stays where it was, and the controller is listed
/// for a headset plugged into it. `classes`: /sys/class/sound.
fn controller_card(classes: &Path, index: u32) -> bool {
    let Ok(interface) = fs::canonicalize(classes.join(format!("card{index}/device"))) else {
        return false;
    };
    interface.parent().is_some_and(|usb| has_joystick(usb, 6))
}

/// A `jsN` within `depth` folders of `dir`, links not followed.
fn has_joystick(dir: &Path, depth: u32) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let joystick = name.strip_prefix("js").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        joystick || (folder && depth > 0 && has_joystick(&entry.path(), depth - 1))
    })
}

fn apply(stands: &Stands) {
    let Some(mixer) = &stands.mixer else {
        return;
    };
    if mixer.switch.is_some() {
        mixer.set_volume(stands.volume);
        mixer.set_muted(stands.muted);
    } else {
        mixer.set_volume(if stands.muted { 0 } else { stands.volume });
    }
}

fn say(stands: &Stands) {
    let (volume, muted) = match &stands.speaker {
        Some(address) => speaker_volume(stands, address),
        None => (stands.volume, stands.muted),
    };
    let mut lines = lines(stands.mixer.is_some() || stands.speaker.is_some(), volume, muted);
    let mixer = stands.mixer.as_ref();
    let headphones = mixer.and_then(Mixer::headphones);
    lines.extend(more_lines(mixer.and_then(Mixer::input), headphones));
    let playing = match &stands.speaker {
        Some(_) => None,
        None => mixer.map(|mixer| mixer.index),
    };
    for (index, name) in &stands.outputs {
        let (name, kind) = card_output(*index, name, playing == Some(*index) && headphones == Some(true));
        let chosen = u8::from(playing == Some(*index));
        lines.push(format!("output\tcard:{index}\t{chosen}\t{name}\t{kind}"));
    }
    for speaker in &stands.speakers {
        let chosen = u8::from(stands.speaker.as_deref() == Some(&speaker.address));
        lines.push(format!("output\tbt:{}\t{chosen}\t{}\tbluetooth", speaker.address, speaker.name));
    }
    if stands.recorded && stands.forward.is_some() {
        lines.push("recorded 1".to_string());
    }
    files::say("sound", &lines);
}

/// What a card is called among the outputs, and what kind it is: one
/// plugged in by USB by its own name, the machine's own as its speakers,
/// or its headphones while they are plugged in.
fn card_output(index: u32, name: &str, headphones: bool) -> (String, &'static str) {
    if Path::new(&format!("/proc/asound/card{index}/usbid")).exists() {
        (name.to_string(), "usb")
    } else if headphones {
        ("Headphones".to_string(), "headphones")
    } else {
        ("Speakers".to_string(), "speaker")
    }
}

/// `output ID`: play to that output from now on.
fn choose(stands: &mut Stands, id: &str) {
    if let Some(address) = id.strip_prefix("bt:") {
        if !stands.speakers.iter().any(|speaker| speaker.address == address) {
            return;
        }
        stands.speaker = Some(address.to_string());
        route(stands);
        apply_speaker(stands, address);
    } else {
        let Ok(card) = id.strip_prefix("card:").unwrap_or(id).parse::<u32>() else {
            return;
        };
        if !stands.outputs.iter().any(|(index, _)| *index == card) {
            return;
        }
        // The dial is that card's from now, set as the volume was.
        stands.speaker = None;
        stands.chosen = Some(card);
        stands.mixer = Mixer::open(stands.chosen);
        apply(stands);
        route(stands);
    }
    keep(stands);
    say(stands);
}

/// A Bluetooth device's volume and whether it is off, as last set.
fn speaker_volume(stands: &Stands, address: &str) -> (u8, bool) {
    stands
        .speaker_volumes
        .get(address)
        .copied()
        .unwrap_or((FIRST_SPEAKER_VOLUME, false))
}

/// Turn the Bluetooth device `address` to its volume, through BlueALSA
/// (to the device itself where it takes a volume, else in BlueALSA):
/// its 0 to 127. Not waited for.
fn apply_speaker(stands: &Stands, address: &str) {
    let Some(speaker) = stands.speakers.iter().find(|speaker| speaker.address == address) else {
        return;
    };
    if !Path::new(AUDIO_CLIENT).exists() {
        return;
    }
    let (volume, muted) = speaker_volume(stands, address);
    let level = (u32::from(volume) * 127 + 50) / 100;
    let pcm = speaker.pcm.clone();
    std::thread::spawn(move || {
        let run = |args: &[&str]| {
            let _ = Command::new(AUDIO_CLIENT)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        };
        run(&["volume", &pcm, &level.to_string()]);
        run(&["mute", &pcm, if muted { "y" } else { "n" }]);
    });
}

/// Whether the loopback card is there, to play into.
fn has_loopback(cards: &str) -> bool {
    card_names(cards)
        .iter()
        .any(|(index, name)| *index == LOOPBACK_CARD && name.starts_with("Loopback"))
}

/// Send the sound where it goes now: the Bluetooth device chosen, else
/// the card. The forwarding is left alone while it runs to there, and
/// started (again) otherwise; the sound library told of it.
fn route(stands: &mut Stands) {
    let cards = fs::read_to_string("/proc/asound/cards").unwrap_or_default();
    let card = stands
        .mixer
        .as_ref()
        .map(|mixer| mixer.index)
        .or(stands.chosen)
        .unwrap_or(0);
    if !has_loopback(&cards) || !Path::new(FORWARD).exists() {
        // As before the loopback: each program to the card, as it starts.
        if let Some((_, mut child)) = stands.forward.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        write_library(&library_text(card));
        return;
    }
    let target = match &stands.speaker {
        Some(address) => Target::Speaker(address.clone()),
        None => Target::Card(card),
    };
    if let Some((now, child)) = &mut stands.forward {
        if *now == target && matches!(child.try_wait(), Ok(None)) {
            return;
        }
        let _ = child.kill();
        let _ = child.wait();
        stands.forward = None;
    }
    let (to, latency, speaker) = match &target {
        Target::Card(_) => ("saule_card", CARD_LATENCY, None),
        Target::Speaker(address) => ("saule_speaker", SPEAKER_LATENCY, Some(address.as_str())),
    };
    write_library(&routed_text(card, speaker));
    let log = || {
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(crate::bluetooth::LOG)
            .map_or_else(|_| Stdio::null(), Stdio::from)
    };
    let mut command = Command::new(FORWARD);
    command
        .args(["-C", if stands.recorded { HEARD } else { LOOPBACK_OUT }, "-P", to])
        .args(["-f", "S16_LE", "-c", "2", "-r", "48000"])
        // Kept in step with the card's clock by the loopback's own rate
        // shift, which costs nothing (alsaloop's "auto" finds it).
        .args(["-t", latency, "-S", "5"])
        .stdin(Stdio::null())
        .stdout(log())
        .stderr(log());
    // Ahead of a page decoding a video, which would otherwise be heard
    // as the sound breaking up.
    unsafe {
        command.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, -15);
            Ok(())
        });
    }
    match command.spawn() {
        Ok(child) => stands.forward = Some((target, child)),
        Err(error) => {
            eprintln!("saule-system: alsaloop did not start: {error}");
            write_library(&library_text(card));
        }
    }
}

/// What follows the volume: the microphone and the headphones' socket.
fn more_lines(input: Option<(u8, bool)>, headphones: Option<bool>) -> Vec<String> {
    let mut lines = vec![format!("input {}", u8::from(input.is_some()))];
    if let Some((level, muted)) = input {
        lines.push(format!("input-volume {level}"));
        lines.push(format!("input-muted {}", u8::from(muted)));
    }
    lines.push(match headphones {
        Some(plugged) => format!("headphones {}", u8::from(plugged)),
        None => "headphones none".to_string(),
    });
    lines
}

/// The cards that can be played through, from the kernel's list of them
/// (`/proc/asound/cards`): those with a volume to turn.
fn outputs(cards: &str) -> Vec<(u32, String)> {
    card_names(cards)
        .into_iter()
        .filter(|(index, _)| *index != LOOPBACK_CARD && Mixer::of(*index).is_some())
        .collect()
}

/// ` 0 [PCH            ]: HDA-Intel - HDA Intel PCH`: the number, and
/// the name after the dash.
fn card_names(cards: &str) -> Vec<(u32, String)> {
    cards
        .lines()
        .filter_map(|line| {
            let (number, rest) = line.trim_start().split_once(' ')?;
            let index = number.parse::<u32>().ok()?;
            let described = rest.split_once("]: ")?.1;
            let name = described
                .split_once(" - ")
                .map_or(described, |(_, name)| name);
            Some((index, name.trim().to_string()))
        })
        .collect()
}

/// ` 0 [bytcrrt5640    ]: bytcr-rt5640 - bytcr-rt5640`: each card's
/// number, with its driver's name and its own (before and after the
/// dash), which a card's `routes` file may be named by.
fn card_kinds(cards: &str) -> Vec<(u32, String)> {
    let mut kinds = Vec::new();
    for line in cards.lines() {
        let Some((number, rest)) = line.trim_start().split_once(' ') else {
            continue;
        };
        let Ok(index) = number.parse::<u32>() else {
            continue;
        };
        let Some((_, described)) = rest.split_once("]: ") else {
            continue;
        };
        for name in described.split(" - ") {
            kinds.push((index, name.trim().to_string()));
        }
    }
    kinds
}

fn write_library(text: &str) {
    if fs::read_to_string(LIBRARY).is_ok_and(|was| was == text) {
        return;
    }
    if let Err(error) = fs::write(LIBRARY, text) {
        eprintln!("saule-system: could not choose the sound card: {error}");
    }
}

/// The loopback card (scripts/patches: number 7): what is played into its
/// first device comes out of its second.
const LOOPBACK_CARD: u32 = 7;
pub const LOOPBACK_IN: &str = "hw:7,0,0";
pub const LOOPBACK_OUT: &str = "hw:7,1,0";
/// What comes out of it, for the forwarding and a recorder at once.
const HEARD: &str = "saule_heard";

/// What the sound library is told with the loopback card there: programs
/// play, mixed, into it, as they would into `card` (`library_text`);
/// recording is still from `card`. And where the forwarding plays to:
/// `saule_card`, the card itself, and `saule_speaker`, the Bluetooth
/// device `speaker` through BlueALSA, on the Bluetooth bus that root
/// alone may use, so no program needs to reach it. `saule_heard` is what
/// the programs play, for a recorder of the screen beside the forwarding:
/// the forwarding (root's) opens it first, and shares it with the display
/// server's account alone, not with the person's apps.
fn routed_text(card: u32, speaker: Option<&str>) -> String {
    let mut text = format!(
        "defaults.pcm.card {card}
defaults.ctl.card {card}

pcm.!default {{
    type asym
    playback.pcm \"saule_out\"
    capture.pcm {{
        type plug
        slave.pcm \"hw:{card},0\"
    }}
}}

pcm.saule_out {{
    type plug
    slave.pcm \"saule_mix\"
}}

pcm.saule_mix {{
    type dmix
    ipc_key 5318
    ipc_key_add_uid false
    ipc_perm 0666
    slave {{
        pcm \"{LOOPBACK_IN}\"
        rate 48000
        format S16_LE
        channels 2
        period_size 1024
        buffer_size 8192
    }}
    bindings {{
        0 0
        1 1
    }}
}}

pcm.saule_heard {{
    type plug
    slave.pcm {{
        type dsnoop
        ipc_key 5319
        ipc_key_add_uid false
        ipc_perm 0660
        ipc_gid display
        slave {{
            pcm \"{LOOPBACK_OUT}\"
            rate 48000
            format S16_LE
            channels 2
            period_size 1024
            buffer_size 16384
        }}
        bindings {{
            0 0
            1 1
        }}
    }}
}}

pcm.saule_card {{
    type plug
    slave.pcm \"hw:{card},0\"
}}

ctl.!default {{
    type hw
    card {card}
}}
"
    );
    if let Some(speaker) = speaker {
        text.push_str(&format!(
            "
pcm.saule_speaker {{
    type plug
    slave.pcm {{
        type bluealsa
        device \"{speaker}\"
        profile \"a2dp\"
        codec \"unchanged\"
        volume \"unchanged\"
        softvol \"unchanged\"
        delay 0
        service \"org.bluealsa\"
    }}
}}
"
        ));
    }
    text
}

/// What the sound library is told of `card`: every program that plays
/// shares it, mixed (`dmix`) at 48 kHz, which the cards here run at (the
/// Iconia's RT5640 behind Intel's SST takes nothing else), each program's
/// own rate and format converted to that (`plug`).
///
/// Without it, a card the library has no file of its own for (the
/// RT5640 has none) is played through as it is (`plughw`): one program
/// at a time. A web page's advert played, and the video after it,
/// opening the card while the advert still held it, had no sound at all.
///
/// The buffer is long (170 ms, in 21 ms periods): a slow processor
/// busy decoding a video falls behind with a short one, and a buffer
/// run dry is heard as crackling.
fn library_text(card: u32) -> String {
    format!(
        "defaults.pcm.card {card}
defaults.ctl.card {card}

pcm.!default {{
    type asym
    playback.pcm \"saule_out\"
    capture.pcm {{
        type plug
        slave.pcm \"hw:{card},0\"
    }}
}}

pcm.saule_out {{
    type plug
    slave.pcm \"saule_mix\"
}}

pcm.saule_mix {{
    type dmix
    ipc_key 5317
    ipc_key_add_uid false
    ipc_perm 0666
    slave {{
        pcm \"hw:{card},0\"
        rate 48000
        format S16_LE
        channels 2
        period_size 1024
        buffer_size 8192
    }}
    bindings {{
        0 0
        1 1
    }}
}}

ctl.!default {{
    type hw
    card {card}
}}
"
    )
}

fn lines(card: bool, volume: u8, muted: bool) -> Vec<String> {
    vec![
        format!("card {}", u8::from(card)),
        format!("volume {volume}"),
        format!("muted {}", u8::from(muted)),
    ]
}

fn keep(stands: &Stands) {
    if std::path::Path::new("/data/system").is_dir() {
        let mut text = format!(
            "volume {}\nmuted {}\n",
            stands.volume,
            u8::from(stands.muted)
        );
        if let Some(card) = stands.chosen {
            text.push_str(&format!("card {card}\n"));
        }
        for (address, (volume, muted)) in &stands.speaker_volumes {
            text.push_str(&format!("speaker {address} {volume} {}\n", u8::from(*muted)));
        }
        let _ = fs::write(KEPT, text);
    }
}

/// The card chosen before, if one was.
fn kept_card() -> Option<u32> {
    fs::read_to_string(KEPT)
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("card ")?.trim().parse().ok())
}

/// Each Bluetooth device's volume, as kept: `speaker ADDRESS VOLUME MUTED`.
fn kept_speakers() -> HashMap<String, (u8, bool)> {
    let text = fs::read_to_string(KEPT).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut words = line.strip_prefix("speaker ")?.split_whitespace();
            let address = words.next()?.to_string();
            let volume = words.next()?.parse::<u8>().ok()?.min(100);
            let muted = words.next().is_some_and(|word| word == "1");
            Some((address, (volume, muted)))
        })
        .collect()
}

fn kept() -> Option<(u8, bool)> {
    parse_kept(&fs::read_to_string(KEPT).ok()?)
}

fn parse_kept(text: &str) -> Option<(u8, bool)> {
    let value = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.trim().parse::<u8>().ok())
    };
    Some((
        value("volume ")?.min(100),
        value("muted ").unwrap_or(0) != 0,
    ))
}

#[cfg(test)]
mod tests {
    /// A DualShock 4's sound card and joystick, as /sys has them: the
    /// card's interface and the gamepad's beside it on one USB device; a
    /// USB headset with no joystick.
    #[test]
    fn a_game_controllers_socket_is_told_from_a_headset() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("saule-sound-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dualshock = root.join("devices/usb1/1-1");
        std::fs::create_dir_all(dualshock.join("1-1:1.0/sound/card1")).unwrap();
        std::fs::create_dir_all(dualshock.join("1-1:1.3/0003:054C:09CC.0002/input/input16/js0")).unwrap();
        let headset = root.join("devices/usb1/1-2");
        std::fs::create_dir_all(headset.join("1-2:1.0/sound/card2")).unwrap();
        std::fs::create_dir_all(headset.join("1-2:1.3/0003:046D:0A44.0003/input/input17/event5")).unwrap();
        let classes = root.join("class/sound");
        std::fs::create_dir_all(&classes).unwrap();
        for (card, interface) in [(1, dualshock.join("1-1:1.0")), (2, headset.join("1-2:1.0"))] {
            std::fs::create_dir_all(classes.join(format!("card{card}"))).unwrap();
            symlink(&interface, classes.join(format!("card{card}/device"))).unwrap();
        }
        assert!(super::controller_card(&classes, 1));
        assert!(!super::controller_card(&classes, 2));
        assert!(!super::controller_card(&classes, 3));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn every_program_shares_the_card_mixed_at_48_khz() {
        let text = super::library_text(1);
        assert!(text.contains("defaults.pcm.card 1\n"));
        assert!(text.contains("type dmix"));
        assert!(text.contains("pcm \"hw:1,0\""));
        assert!(text.contains("rate 48000"));
        assert!(text.contains("playback.pcm \"saule_out\""));
        // Braces balanced: the library reads none of a file with a
        // stray one.
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }

    use super::*;

    #[test]
    fn the_structures_are_the_kernel_s_size() {
        assert_eq!(std::mem::size_of::<ElemId>(), 64);
        assert_eq!(std::mem::size_of::<ElemList>(), 80);
        assert_eq!(std::mem::size_of::<ElemInfo>(), 272);
        assert_eq!(std::mem::size_of::<ElemValue>(), 1224);
        // And so the requests are the numbers <sound/asound.h> works out.
        assert_eq!(ELEM_LIST as u32, 0xc050_5510);
        assert_eq!(ELEM_INFO as u32, 0xc110_5511);
        assert_eq!(ELEM_READ as u32, 0xc4c8_5512);
        assert_eq!(ELEM_WRITE as u32, 0xc4c8_5513);
    }

    #[test]
    fn the_microphone_and_the_socket_follow_the_volume() {
        assert_eq!(
            more_lines(Some((70, true)), Some(false)),
            ["input 1", "input-volume 70", "input-muted 1", "headphones 0"]
        );
        assert_eq!(more_lines(None, None), ["input 0", "headphones none"]);
    }

    #[test]
    fn the_loopback_card_is_found_by_its_number_and_name() {
        let cards = " 0 [Intel          ]: HDA-Intel - HDA Intel\n\
                     \x20                     HDA Intel at 0xfebf0000 irq 32\n\
                     \x207 [Loopback       ]: Loopback - Loopback\n\
                     \x20                     Loopback 1\n";
        assert!(super::has_loopback(cards));
        assert!(!super::has_loopback(" 0 [Intel          ]: HDA-Intel - HDA Intel\n"));
    }

    #[test]
    fn programs_play_into_the_loopback_and_the_forwarding_out_of_it() {
        let text = super::routed_text(0, None);
        assert!(text.contains("pcm \"hw:7,0,0\""));
        assert!(text.contains("pcm.saule_card"));
        assert!(text.contains("slave.pcm \"hw:0,0\""));
        assert!(!text.contains("saule_speaker"));
        // Heard by a recorder of the screen too, and by no app.
        let heard = &text[text.find("pcm.saule_heard").unwrap()..];
        assert!(heard.contains("type dsnoop") && heard.contains("pcm \"hw:7,1,0\""));
        assert!(heard.contains("ipc_perm 0660") && heard.contains("ipc_gid display"));
        assert_eq!(text.matches('{').count(), text.matches('}').count());
        let text = super::routed_text(0, Some("84:26:7A:2B:E7:FD"));
        assert!(text.contains("device \"84:26:7A:2B:E7:FD\""));
    }

    #[test]
    fn the_kernel_s_list_of_cards_gives_each_a_number_and_a_name() {
        let cards = " 0 [PCH            ]: HDA-Intel - HDA Intel PCH\n\
                     \x20                     HDA Intel PCH at 0xf7f10000 irq 33\n\
                     \x20 2 [Device         ]: USB-Audio - USB Audio Device\n\
                     \x20                     C-Media USB Audio Device at usb-1\n";
        assert_eq!(
            card_names(cards),
            [
                (0, "HDA Intel PCH".to_string()),
                (2, "USB Audio Device".to_string())
            ]
        );
        assert_eq!(card_names("--- no soundcards ---\n"), []);
    }

    #[test]
    fn a_card_is_known_by_its_driver_s_name_and_its_own() {
        let cards = " 0 [bytcrrt5640    ]: bytcr-rt5640 - bytcr-rt5640\n\
                     \x20                     bytcr-rt5640-stereo-spk-dmic1-mic\n\
                     \x201 [PCH            ]: HDA-Intel - HDA Intel PCH\n";
        assert_eq!(
            card_kinds(cards),
            vec![
                (0, "bytcr-rt5640".to_string()),
                (0, "bytcr-rt5640".to_string()),
                (1, "HDA-Intel".to_string()),
                (1, "HDA Intel PCH".to_string()),
            ]
        );
    }

    #[test]
    fn a_volume_is_a_share_of_the_dial_s_range() {
        // A Realtek master: 0 to 87.
        assert_eq!(raw_of(0, 0, 87), 0);
        assert_eq!(raw_of(100, 0, 87), 87);
        assert_eq!(raw_of(50, 0, 87), 44);
        assert_eq!(percent_of(44, 0, 87), 51);
        assert_eq!(percent_of(87, 0, 87), 100);
        // A range that doesn't start at nothing.
        assert_eq!(raw_of(50, -64, 0), -32);
        assert_eq!(percent_of(-32, -64, 0), 50);
        // No range at all.
        assert_eq!(percent_of(5, 3, 3), 0);
    }

    #[test]
    fn a_dial_s_decibels_are_read_from_its_scale() {
        // The RT5640's DAC1: -65.625 dB in 0.375 dB steps (stored as
        // -6562 and 37), 0 to 175.
        let dac = scale_from(&[TLV_DB_SCALE, 8, (-6562i32) as u32, 37], 0, 175).unwrap();
        assert_eq!(dac, Scale { least: -6562, step: 37 });
        // Its speaker amplifier: -46.5 dB in 1.5 dB steps, 0 to 39.
        let speaker = scale_from(&[TLV_DB_SCALE, 8, (-4650i32) as u32, 150], 0, 39).unwrap();
        assert_eq!(speaker.raw(0.0, 0, 39), 31);
        let minmax = scale_from(&[TLV_DB_MINMAX, 8, (-6000i32) as u32, 0], 0, 60).unwrap();
        assert_eq!(minmax.step, 100);
        assert_eq!(scale_from(&[3, 24, 0, 0], 0, 10), None);
    }

    fn dial(min: i64, max: i64, scale: Option<Scale>) -> Elem {
        Elem {
            id: unsafe { std::mem::zeroed() },
            kind: 1,
            min,
            max,
            channels: 2,
            scale,
        }
    }

    #[test]
    fn a_dial_behind_the_volume_goes_to_0_db_not_past_it() {
        let speaker = dial(0, 39, Some(Scale { least: -4650, step: 150 }));
        assert_eq!(unity(&speaker), 31);
        let pcm = dial(0, 255, Some(Scale { least: -5100, step: 20 }));
        assert_eq!(unity(&pcm), 255);
        assert_eq!(unity(&dial(0, 87, None)), 87);
    }

    #[test]
    fn a_volume_with_decibels_follows_the_ear() {
        let dac = dial(0, 175, Some(Scale { least: -6562, step: 37 }));
        // All of it at its top (-0.87 dB), half of it about 18 dB below
        // that, none silent.
        assert_eq!(raw_for(100, &dac), 175);
        let half = dac.scale.unwrap().decibels(raw_for(50, &dac), 0);
        assert!((half + 0.87 + 18.06).abs() < 0.4, "{half}");
        assert_eq!(raw_for(0, &dac), 0);
        assert_eq!(raw_for(5, &dac), 1);
        // Read back within a step's worth.
        for percent in [10u8, 20, 50, 76, 90, 100] {
            let back = percent_for(raw_for(percent, &dac), &dac);
            assert!((i32::from(back) - i32::from(percent)).abs() <= 2, "{percent} -> {back}");
        }
        // A dial whose top is over 0 dB stops at 0 dB.
        let speaker = dial(0, 39, Some(Scale { least: -4650, step: 150 }));
        assert_eq!(raw_for(100, &speaker), 31);
    }

    #[test]
    fn every_volume_survives_the_trip_to_the_dial_and_back() {
        // On a dial with at least as many steps as there are percents.
        for percent in 0..=100u8 {
            assert_eq!(percent_of(raw_of(percent, 0, 255), 0, 255), percent);
        }
    }

    #[test]
    fn what_was_kept_is_read_back() {
        assert_eq!(parse_kept("volume 35\nmuted 1\n"), Some((35, true)));
        assert_eq!(parse_kept("volume 250\n"), Some((100, false)));
        assert_eq!(parse_kept("muted 1\n"), None);
        assert_eq!(parse_kept(""), None);
    }

    #[test]
    fn how_it_stands_is_three_lines() {
        assert_eq!(lines(true, 60, false), ["card 1", "volume 60", "muted 0"]);
        assert_eq!(lines(false, 0, true), ["card 0", "volume 0", "muted 1"]);
    }

    #[test]
    fn a_name_ends_at_its_first_nothing() {
        let mut id: ElemId = unsafe { std::mem::zeroed() };
        id.name[..6].copy_from_slice(b"Master");
        assert_eq!(name_of(&id), "Master");
    }
}

//! The page for a system that could not start, as a Mac has one: a circle
//! with a line across it (the kernel's, `start_screen.rs`), a few words, and
//! what can be done.
//!
//!   a keyboard       Return restarts, Escape shows what was said
//!   the power button restarts at once: all a tablet has to press
//!   nothing          it turns off after a minute
//!
//! It fades in from black, and out to it before the machine restarts.

use std::fs::{self, File};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use crate::failure;
use crate::start_screen::{self, Terminal, for_terminal};

/// What somebody in front of the machine decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Restart,
    PowerOff,
}

/// How long the words stay before the machine is turned off, and how long
/// the details are left for reading.
const STAYS: Duration = Duration::from_secs(60);
const READING: Duration = Duration::from_secs(15 * 60);

/// The words' fade: the kernel's own for the sign beside them.
const FADES: u32 = 400;
const STEP: u32 = 20;
/// The terminal's grey, and its white for what is bold.
const GREY: u32 = 0xaa;
const WHITE: u32 = 0xff;

const KEYS: &str = "\r\nReturn restarts the computer. Escape turns it off.\r\n";

/// Says that the system could not start, and waits for what to do. `None`
/// on a machine without a start screen, whose text is on the screen already.
pub fn failed(kept: bool) -> Option<Answer> {
    if !start_screen::there() {
        return None;
    }
    let terminal = Terminal::open()?;
    let mut buttons = Buttons::find();
    let mut details = start_screen::take_text();
    let mut words = String::new();
    if details {
        terminal.text();
        terminal.print(KEYS);
    } else {
        // What the terminal kept unseen is wiped before it is shown.
        start_screen::out();
        terminal.print("\x1b[2J\x1b[H\x1b[?25l");
        terminal.text();
        let (rows, columns) = terminal.size();
        words = page(rows, columns, kept, buttons.keyboard, !buttons.power.is_empty());
        start_screen::sign();
        fade(&terminal, &words, true);
    }
    let answer = answer(&terminal, &mut buttons, &mut details);
    if !details {
        // The sign goes by itself, beside them.
        std::thread::scope(|both| {
            both.spawn(start_screen::out);
            fade(&terminal, &words, false);
        });
    }
    Some(answer)
}

fn answer(terminal: &Terminal, buttons: &mut Buttons, details: &mut bool) -> Answer {
    let mut until = Instant::now() + if *details { READING } else { STAYS };
    loop {
        let now = Instant::now();
        if now >= until {
            return Answer::PowerOff;
        }
        buttons.wait(terminal.fd(), until - now);
        if buttons.pressed() {
            return Answer::Restart;
        }
        for key in terminal.keys() {
            match key.as_slice() {
                b"\r" | b"\n" => return Answer::Restart,
                b"\x1b" if *details => return Answer::PowerOff,
                b"\x1b" | b"v" | b"V" => {
                    *details = true;
                    until = Instant::now() + READING;
                    terminal.print("\x1b[2J\x1b[H\x1b[?25h");
                    terminal.print(&for_terminal(&failure::details()));
                    terminal.print(KEYS);
                }
                _ => {}
            }
        }
    }
}

/// The words coming out of the black, or going into it: written again in
/// each step's colours.
fn fade(terminal: &Terminal, words: &str, into: bool) {
    for ms in (STEP..=FADES).step_by(STEP as usize) {
        let light = light(if into { ms } else { FADES - ms });
        terminal.print(&format!("{}{words}", colours(light)));
        std::thread::sleep(Duration::from_millis(STEP.into()));
    }
    if !into {
        // What init and the kernel say as the machine ends is written in
        // black too: nothing comes up again.
        let black: String = (0..16).map(|colour| format!("\x1b]P{colour:x}000000")).collect();
        terminal.print(&format!("{black}\x1b[2J"));
    }
}

/// How much light `ms` into the fade, 0 to 256: the kernel's own curve.
fn light(ms: u32) -> u32 {
    let ms = ms.min(FADES);
    ms * ms * (3 * FADES - 2 * ms) / (FADES * FADES / 256 * FADES)
}

/// The terminal's two colours that the words are in, so far lit.
fn colours(light: u32) -> String {
    let (grey, white) = (GREY * light / 256, WHITE * light / 256);
    format!("\x1b]P7{grey:02x}{grey:02x}{grey:02x}\x1b]PF{white:02x}{white:02x}{white:02x}")
}

/// The words under the sign, each line in the middle of the screen: what
/// can be pressed is what the machine has.
fn page(rows: usize, columns: usize, kept: bool, keyboard: bool, power: bool) -> String {
    let mut lines = vec!["\x1b[1mSaule Linux could not start\x1b[0m", ""];
    if kept {
        lines.push("A report was saved to the partition SAULE-EFI:");
        lines.push("saule-failure.txt");
        lines.push("");
    }
    if keyboard {
        lines.push("Return: Restart    Escape: Show Details");
    } else if power {
        lines.push("Power Button: Restart");
    }
    lines.push(if keyboard { "The computer turns off in a minute." } else { "Turns off in a minute." });
    let from = rows * 5 / 8 + 1;
    let mut text = String::new();
    for (i, line) in lines.iter().enumerate() {
        let seen = line.replace("\x1b[1m", "").replace("\x1b[0m", "");
        // Too long for a narrow screen: from its edge, and on to the next.
        let left = columns.saturating_sub(seen.len()) / 2 + 1;
        text.push_str(&format!("\x1b[{};{left}H{line}", from + i));
    }
    text
}

/// The machine's own buttons, and whether there is a keyboard to answer on.
struct Buttons {
    power: Vec<File>,
    keyboard: bool,
}

const KEY_ESCAPE: usize = 1;
const KEY_RETURN: usize = 28;
const KEY_A: usize = 30;
const KEY_POWER: usize = 116;
/// As many bytes as hold a bit for every key there is.
const KEYS_BYTES: usize = 96;
/// The port of a laptop's own keyboard, which a tablet's firmware can say
/// it has with nothing at it.
const BUS_I8042: u16 = 0x11;

impl Buttons {
    fn find() -> Buttons {
        let tablet = fs::read_to_string("/sys/class/dmi/id/chassis_type")
            .is_ok_and(|kind| matches!(kind.trim(), "30" | "32"));
        let mut found = Buttons { power: Vec::new(), keyboard: false };
        for entry in fs::read_dir("/dev/input").into_iter().flatten().flatten() {
            if !entry.file_name().to_string_lossy().starts_with("event") {
                continue;
            }
            let Ok(device) = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(entry.path())
            else {
                continue;
            };
            let (keys, bus) = asked(&device);
            found.keyboard |= types(&keys) && !(tablet && bus == BUS_I8042);
            if has(&keys, KEY_POWER) {
                found.power.push(device);
            }
        }
        found
    }

    /// Until a key, a button or `most`.
    fn wait(&self, terminal: libc::c_int, most: Duration) {
        let mut polled: Vec<libc::pollfd> = std::iter::once(terminal)
            .chain(self.power.iter().map(AsRawFd::as_raw_fd))
            .map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
            .collect();
        let ms = most.as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        // SAFETY: as many structures as said.
        unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as libc::nfds_t, ms) };
    }

    /// Whether the power button has gone down since. A device taken out is
    /// let go of: it would be ready to be read for ever.
    fn pressed(&mut self) -> bool {
        let mut pressed = false;
        self.power.retain_mut(|device| {
            let mut bytes = [0u8; EVENT * 64];
            loop {
                match device.read(&mut bytes) {
                    Ok(0) => return false,
                    Ok(read) => pressed |= power_down(&bytes[..read]),
                    Err(error) => return error.kind() == std::io::ErrorKind::WouldBlock,
                }
            }
        });
        pressed
    }
}

/// The keys `device` has, a bit for each, and the bus it is on.
fn asked(device: &File) -> ([u8; KEYS_BYTES], u16) {
    const READ: u32 = 2 << 30;
    // EVIOCGBIT(EV_KEY, KEYS_BYTES) and EVIOCGID.
    let bits = READ | (KEYS_BYTES as u32) << 16 | (b'E' as u32) << 8 | 0x21;
    let id = READ | 8 << 16 | (b'E' as u32) << 8 | 0x02;
    let mut keys = [0u8; KEYS_BYTES];
    let mut who = [0u16; 4];
    // SAFETY: each fills no more than the buffer whose length it is given.
    unsafe {
        libc::ioctl(device.as_raw_fd(), bits as libc::Ioctl, keys.as_mut_ptr());
        libc::ioctl(device.as_raw_fd(), id as libc::Ioctl, who.as_mut_ptr());
    }
    (keys, who[0])
}

fn has(keys: &[u8], key: usize) -> bool {
    keys.get(key / 8).is_some_and(|byte| byte >> (key % 8) & 1 == 1)
}

/// Whether what the page says can be pressed on it.
fn types(keys: &[u8]) -> bool {
    [KEY_ESCAPE, KEY_RETURN, KEY_A].iter().all(|key| has(keys, *key))
}

/// The size of the kernel's `input_event`: a time, then a type, a code and
/// a value.
const EVENT: usize = std::mem::size_of::<libc::input_event>();

fn power_down(events: &[u8]) -> bool {
    const EV_KEY: u16 = 1;
    events.chunks_exact(EVENT).any(|event| {
        let end = &event[EVENT - 8..];
        let kind = u16::from_ne_bytes([end[0], end[1]]);
        let code = u16::from_ne_bytes([end[2], end[3]]);
        let value = i32::from_ne_bytes([end[4], end[5], end[6], end[7]]);
        kind == EV_KEY && code as usize == KEY_POWER && value == 1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_words_are_in_the_middle_of_any_screen() {
        for (rows, columns) in [(67, 240), (50, 160), (80, 100), (37, 128), (54, 60)] {
            let page = page(rows, columns, true, true, true);
            let title = "Saule Linux could not start";
            let left = (columns - title.len()) / 2 + 1;
            assert!(page.contains(&format!("\x1b[{};{left}H\x1b[1m{title}", rows * 5 / 8 + 1)));
        }
        assert!(!page(37, 128, false, true, true).contains("SAULE-EFI"));
        // Narrower than the words: from the edge.
        assert!(page(40, 30, true, true, true).contains(";1HA report"));
    }

    #[test]
    fn without_a_keyboard_the_page_names_the_power_button() {
        let tablet = page(80, 100, false, false, true);
        assert!(tablet.contains("Power Button: Restart"));
        assert!(!tablet.contains("Return") && !tablet.contains("Escape"));
        let computer = page(50, 160, false, true, true);
        assert!(computer.contains("Return: Restart") && !computer.contains("Power Button"));
        // Nothing to press is not said to be there.
        assert!(!page(50, 160, false, false, false).contains("Restart"));
    }

    #[test]
    fn the_power_button_counts_as_it_goes_down() {
        let event = |kind: u16, code: u16, value: i32| {
            let mut bytes = vec![0u8; EVENT - 8];
            bytes.extend(kind.to_ne_bytes());
            bytes.extend(code.to_ne_bytes());
            bytes.extend(value.to_ne_bytes());
            bytes
        };
        assert!(power_down(&[event(1, 116, 1), event(0, 0, 0)].concat()));
        // Let go of, held, another key, and nothing.
        for other in [event(1, 116, 0), event(1, 116, 2), event(1, 114, 1), Vec::new()] {
            assert!(!power_down(&other));
        }
    }

    #[test]
    fn a_keyboard_has_letters_and_the_keys_that_are_named() {
        let mut keys = [0u8; KEYS_BYTES];
        keys[KEY_POWER / 8] |= 1 << (KEY_POWER % 8);
        assert!(has(&keys, KEY_POWER) && !types(&keys));
        for key in [KEY_ESCAPE, KEY_RETURN, KEY_A] {
            keys[key / 8] |= 1 << (key % 8);
        }
        assert!(types(&keys));
    }

    #[test]
    fn the_words_come_out_of_black_in_rising_steps() {
        assert_eq!(colours(light(0)), "\x1b]P7000000\x1b]PF000000");
        assert_eq!(colours(light(FADES)), "\x1b]P7a9a9a9\x1b]PFffffff".replace("a9", "aa"));
        let steps: Vec<u32> = (0..=FADES).step_by(STEP as usize).map(light).collect();
        assert!(steps.windows(2).all(|two| two[0] <= two[1] && two[1] - two[0] <= 20));
    }
}

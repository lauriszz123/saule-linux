//! Keys, as the display server names them (Shine's names, `keyboard.rs`'s
//! `KEY_TABLE`, and the spelled-out ones it also reads: where the key is
//! on a US keyboard, whatever the layout), as Linux numbers them: what a
//! Wayland app is sent, and reads through the keymap it was given, so
//! that it types what the person's layout says.

use smithay::input::keyboard::xkb;

/// Shift, and AltGr (what a layout's third level is reached by).
pub const SHIFT: u32 = 42;
pub const ALT_GR: u32 = 100;

/// Is `code` a modifier: held with another key rather than typing?
pub fn is_modifier(code: u32) -> bool {
    matches!(code, 29 | 42 | 54 | 56 | 97 | 100 | 125 | 126)
}

/// The Super keys, left and right.
pub fn is_super(code: u32) -> bool {
    matches!(code, 125 | 126)
}

const LEFT_CTRL: u32 = 29;
const LEFT_SHIFT: u32 = 42;

/// A Mac's Command shortcut sent as Super with `code` (A, C, V, X, Z): the
/// modifiers a Linux app has it on. Ctrl; in a terminal, select all, copy
/// and paste with Shift as well (Ctrl+A and Ctrl+C are the shell's). None for any other key.
pub fn command_as(code: u32, terminal: bool) -> Option<&'static [u32]> {
    const CTRL: &[u32] = &[LEFT_CTRL];
    const CTRL_SHIFT: &[u32] = &[LEFT_CTRL, LEFT_SHIFT];
    match code {
        30 | 46 | 47 if terminal => Some(CTRL_SHIFT),
        30 | 46 | 47 | 45 | 44 => Some(CTRL),
        _ => None,
    }
}

/// Whether the app called `app_id` (its Wayland app id) is a terminal.
pub fn is_terminal(app_id: &str) -> bool {
    let id = app_id.to_ascii_lowercase();
    ["terminal", "foot", "kitty", "alacritty", "konsole", "xterm", "wezterm", "terminator", "tilix", "kgx", "console", "ghostty", "st-256color", "urxvt"]
        .iter()
        .any(|name| id.contains(name))
}

/// The key that types `c` in `keymap`'s first layout, and the
/// modifiers it is typed with (`SHIFT`, `ALT_GR`): how text typed on the
/// on-screen keyboard, which comes as text and not as keys, reaches a
/// Wayland app. None for a character the layout has no key for.
pub fn find(keymap: &xkb::Keymap, c: char) -> Option<(u32, &'static [u32])> {
    match c {
        '\n' | '\r' => return Some((28, &[])),
        '\t' => return Some((15, &[])),
        _ => {}
    }
    let wanted = xkb::utf32_to_keysym(c as u32);
    // The plainest way to type it first: no modifier, then Shift, AltGr,
    // and both.
    const LEVELS: [&[u32]; 4] = [&[], &[SHIFT], &[ALT_GR], &[SHIFT, ALT_GR]];
    for (level, held) in LEVELS.iter().enumerate() {
        let first = keymap.min_keycode().raw();
        let last = keymap.max_keycode().raw();
        for keycode in first..=last {
            let key = xkb::Keycode::new(keycode);
            if keycode < 8 || level as u32 >= keymap.num_levels_for_key(key, 0) {
                continue;
            }
            if keymap.key_get_syms_by_level(key, 0, level as u32) == [wanted] {
                return Some((keycode - 8, held));
            }
        }
    }
    None
}

/// The Linux key code (`linux/input-event-codes.h`) of the key Shine
/// calls `name`.
pub fn code(name: &str) -> Option<u32> {
    Some(match name {
        "a" => 30,
        "b" => 48,
        "c" => 46,
        "d" => 32,
        "e" => 18,
        "f" => 33,
        "g" => 34,
        "h" => 35,
        "i" => 23,
        "j" => 36,
        "k" => 37,
        "l" => 38,
        "m" => 50,
        "n" => 49,
        "o" => 24,
        "p" => 25,
        "q" => 16,
        "r" => 19,
        "s" => 31,
        "t" => 20,
        "u" => 22,
        "v" => 47,
        "w" => 17,
        "x" => 45,
        "y" => 21,
        "z" => 44,
        "1" => 2,
        "2" => 3,
        "3" => 4,
        "4" => 5,
        "5" => 6,
        "6" => 7,
        "7" => 8,
        "8" => 9,
        "9" => 10,
        "0" => 11,
        "space" => 57,
        "enter" | "return" => 28,
        "esc" | "escape" => 1,
        "backspace" => 14,
        "tab" => 15,
        "del" | "delete" => 111,
        "insert" => 110,
        "home" => 102,
        "end" => 107,
        "pageup" => 104,
        "pagedown" => 109,
        "pause" => 119,
        "menu" => 127,
        "capslock" => 58,
        "numlock" => 69,
        "scrolllock" => 70,
        "left" => 105,
        "right" => 106,
        "up" => 103,
        "down" => 108,
        "lshift" => 42,
        "rshift" => 54,
        "lctrl" => 29,
        "rctrl" => 97,
        "lalt" => 56,
        "ralt" => 100,
        "lwin" | "lgui" => 125,
        "rwin" | "rgui" => 126,
        "quote" | "'" => 40,
        "grave" | "`" => 41,
        "backslash" | "\\" => 43,
        "comma" | "," => 51,
        "equals" | "=" => 13,
        "leftbracket" | "[" => 26,
        "minus" | "-" => 12,
        "period" | "." => 52,
        "rightbracket" | "]" => 27,
        "semicolon" | ";" => 39,
        "slash" | "/" => 53,
        "f1" => 59,
        "f2" => 60,
        "f3" => 61,
        "f4" => 62,
        "f5" => 63,
        "f6" => 64,
        "f7" => 65,
        "f8" => 66,
        "f9" => 67,
        "f10" => 68,
        "f11" => 87,
        "f12" => 88,
        "f13" => 183,
        "f14" => 184,
        "f15" => 185,
        "kp0" => 82,
        "kp1" => 79,
        "kp2" => 80,
        "kp3" => 81,
        "kp4" => 75,
        "kp5" => 76,
        "kp6" => 77,
        "kp7" => 71,
        "kp8" => 72,
        "kp9" => 73,
        "kp." => 83,
        "kp/" => 98,
        "kp*" => 55,
        "kp-" => 74,
        "kp+" => 78,
        "kpenter" => 96,
        _ => return None,
    })
}

/// Mouse buttons as the display server numbers them (1 left, 2 right, 3
/// middle), as Linux does (`BTN_LEFT`, …).
pub fn button(button: i64) -> Option<u32> {
    match button {
        1 => Some(0x110),
        2 => Some(0x111),
        3 => Some(0x112),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_shortcut_is_ctrl_s() {
        let keys = |name: &str, terminal| command_as(code(name).unwrap(), terminal);
        for name in ["a", "c", "v", "x", "z"] {
            assert_eq!(keys(name, false), Some([LEFT_CTRL].as_slice()), "{name}");
        }
        for name in ["a", "c", "v"] {
            assert_eq!(keys(name, true), Some([LEFT_CTRL, LEFT_SHIFT].as_slice()), "{name}");
        }
        assert_eq!(keys("b", false), None);
    }

    #[test]
    fn letters_digits_and_modifiers_have_their_linux_codes() {
        assert_eq!(code("a"), Some(30));
        assert_eq!(code("0"), Some(11));
        assert_eq!(code("lctrl"), Some(29));
        assert_eq!(code("kpenter"), Some(96));
        assert_eq!(code("return"), Some(28));
        assert_eq!(code("/"), Some(53));
        assert_eq!(code("\\"), Some(43));
        assert_eq!(code("nothing"), None);
        assert_eq!(button(2), Some(0x111));
    }
}

#[cfg(test)]
mod finding {
    use super::*;

    fn keymap(layout: &str) -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .expect("the layout")
    }

    #[test]
    fn us_letters_digits_and_shifted_signs() {
        let us = keymap("us");
        assert_eq!(find(&us, 'a'), Some((30, &[][..])));
        assert_eq!(find(&us, 'A'), Some((30, &[SHIFT][..])));
        assert_eq!(find(&us, '1'), Some((2, &[][..])));
        assert_eq!(find(&us, '!'), Some((2, &[SHIFT][..])));
        assert_eq!(find(&us, ' '), Some((57, &[][..])));
        assert_eq!(find(&us, '/'), Some((53, &[][..])));
        assert_eq!(find(&us, ':'), Some((39, &[SHIFT][..])));
        assert_eq!(find(&us, '\n'), Some((28, &[][..])));
        assert_eq!(find(&us, 'ą'), None);
    }

    #[test]
    fn the_layouts_own_letters() {
        let lt = keymap("lt");
        // Lithuanian letters are on the number row, unshifted.
        assert_eq!(find(&lt, 'ą'), Some((2, &[][..])));
        assert_eq!(find(&lt, 'Ą'), Some((2, &[SHIFT][..])));
        assert_eq!(find(&lt, 'a'), Some((30, &[][..])));
    }
}

/// Saule's pointer (shine's `Mouse.setCursor` name) for a shape a
/// Wayland app names: the nearest of Saule's set where it has no such
/// picture (a busy pointer is the arrow, a zoom the crosshair).
pub fn cursor_name(icon: smithay::input::pointer::CursorIcon) -> &'static str {
    use smithay::input::pointer::CursorIcon as I;
    match icon {
        I::Text | I::VerticalText => "ibeam",
        I::Pointer | I::Alias | I::Copy => "pointer",
        I::Grab => "hand",
        I::Grabbing => "grab",
        I::Crosshair | I::Cell | I::ZoomIn | I::ZoomOut => "crosshair",
        I::Move | I::AllScroll => "resizeall",
        I::EResize | I::WResize | I::EwResize | I::ColResize => "resizeleftright",
        I::NResize | I::SResize | I::NsResize | I::RowResize => "resizeupdown",
        I::NwResize | I::SeResize | I::NwseResize => "resizenwse",
        I::NeResize | I::SwResize | I::NeswResize => "resizenesw",
        _ => "arrow",
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::cursor_name;
    use smithay::input::pointer::CursorIcon as I;

    #[test]
    fn named_pointers_map_onto_saules_set() {
        assert_eq!(cursor_name(I::Text), "ibeam");
        assert_eq!(cursor_name(I::Pointer), "pointer");
        assert_eq!(cursor_name(I::Grabbing), "grab");
        assert_eq!(cursor_name(I::EwResize), "resizeleftright");
        assert_eq!(cursor_name(I::Wait), "arrow");
    }
}

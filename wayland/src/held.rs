//! Keys and buttons that are down, let go of where nobody will say they
//! were: the window manager tells a key and a button let go of to the
//! window they were pressed in, and to none once that has closed or lost
//! the keyboard. An app told of a press alone holds that key for ever, and
//! so does every other: the keyboard and the pointer are one for all.

use smithay::backend::input::ButtonState;
use smithay::input::pointer::ButtonEvent;
use smithay::utils::SERIAL_COUNTER;

use crate::state::{State, Window};

impl State {
    /// Every key held in window `at` let go of, as the app was told of it.
    pub(crate) fn keys_up(&mut self, at: usize) {
        let window = &mut self.windows[at];
        window.command = false;
        window.lifted.clear();
        let mut held = std::mem::take(&mut window.held);
        // Those pressed as Command's were sent as others.
        for (code, key, with) in std::mem::take(&mut window.commanded) {
            held.retain(|&c| c != code);
            held.push(key);
            held.extend(with.into_iter().rev());
        }
        for code in held {
            self.send_key(code, false);
        }
    }

    /// The display server's window `key` closed, a window or a menu: the
    /// button pressed in it is let go of.
    pub(crate) fn close_shown(&mut self, key: u64) {
        self.display.close(key);
        let pressed: Vec<u32> = self.buttons.extract_if(.., |(of, _)| *of == key).map(|(_, button)| button).collect();
        if pressed.is_empty() {
            return;
        }
        self.hold.pressed = false;
        if self.finger_up() {
            return;
        }
        let pointer = self.pointer.clone();
        for button in pressed {
            let (serial, time) = (SERIAL_COUNTER.next_serial(), self.time());
            pointer.button(self, &ButtonEvent { serial, time, button, state: ButtonState::Released });
        }
        pointer.frame(self);
    }

    /// Window `at` closed: it, its menus, and what is held in them.
    pub(crate) fn close_window(&mut self, at: usize) -> Window {
        self.keys_up(at);
        self.close_popups(at);
        let gone = self.windows.remove(at);
        self.close_shown(gone.key);
        gone
    }
}

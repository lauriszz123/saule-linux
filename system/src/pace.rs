//! How often this looks at things that say nothing of themselves (what is
//! plugged in, how the network stands): as each of them needs while the
//! screen is on, and less often while it is off, when nobody sees what
//! has changed (#97). The screen coming on ends every wait at once, so
//! what is on it is as things are.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How much longer a wait is while the screen is off.
const DARK: u32 = 5;

struct Pace {
    dark: Mutex<bool>,
    changed: Condvar,
}

static PACE: Pace = Pace {
    dark: Mutex::new(false),
    changed: Condvar::new(),
};

/// `screen on|off`: the window manager's.
pub fn screen(rest: &str) {
    match rest.trim() {
        "off" => PACE.turn(true),
        "on" => PACE.turn(false),
        _ => {}
    }
}

/// Wait `every`, or while the screen is off `DARK` times as long, until it
/// comes on.
pub fn rest(every: Duration) {
    PACE.rest(every);
}

impl Pace {
    fn turn(&self, dark: bool) {
        if let Ok(mut now) = self.dark.lock() {
            *now = dark;
            self.changed.notify_all();
        }
    }

    fn rest(&self, every: Duration) {
        let began = Instant::now();
        let Ok(mut dark) = self.dark.lock() else {
            std::thread::sleep(every);
            return;
        };
        loop {
            let whole = if *dark { every * DARK } else { every };
            let Some(left) = whole.checked_sub(began.elapsed()).filter(|left| !left.is_zero()) else {
                return;
            };
            dark = match self.changed.wait_timeout(dark, left) {
                Ok((dark, _)) => dark,
                Err(_) => return,
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_longer_in_the_dark_and_ends_as_the_screen_comes_on() {
        let pace: &'static Pace = Box::leak(Box::new(Pace { dark: Mutex::new(false), changed: Condvar::new() }));
        let every = Duration::from_millis(100);
        let took = || {
            let began = Instant::now();
            pace.rest(every);
            began.elapsed()
        };
        assert!(took() < Duration::from_millis(400));
        pace.turn(true);
        assert!(took() >= Duration::from_millis(500));

        let waker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            pace.turn(false);
        });
        let dark = took();
        waker.join().unwrap();
        assert!(dark >= Duration::from_millis(150) && dark < Duration::from_millis(450), "{dark:?}");
    }
}

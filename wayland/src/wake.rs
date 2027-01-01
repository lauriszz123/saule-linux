//! A thread woken by another that has something for it.

use std::os::fd::RawFd;
use std::sync::OnceLock;

/// What a thread waits on beside its descriptors, one more of them.
pub struct Bell(OnceLock<RawFd>);

/// The main loop's.
pub static MAIN: Bell = Bell::new();

impl Bell {
    pub const fn new() -> Bell {
        Bell(OnceLock::new())
    }

    pub fn fd(&self) -> RawFd {
        // SAFETY: a plain system call; it is kept as long as the process.
        *self.0.get_or_init(|| unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })
    }

    pub fn ring(&self) {
        let one = 1u64;
        // SAFETY: eight bytes, as an eventfd takes.
        unsafe { libc::write(self.fd(), (&raw const one).cast(), 8) };
    }

    /// Heard: from now on the next time counts.
    pub fn heard(&self) {
        let mut times = 0u64;
        // SAFETY: eight bytes, as an eventfd gives.
        unsafe { libc::read(self.fd(), (&raw mut times).cast(), 8) };
    }
}

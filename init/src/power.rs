//! Power off and reboot, and the signals that ask for them.
//!
//! The conventions BusyBox's `poweroff`/`reboot` follow, so those work too:
//!
//!   SIGUSR2  → power off
//!   SIGTERM  → reboot
//!   SIGINT   → reboot (the kernel sends it for Ctrl-Alt-Del)

use std::sync::atomic::{AtomicI32, Ordering};

const NONE: i32 = 0;

/// The last power signal received, or `NONE`. A handler may only touch
/// atomics, so it records the signal and `waitpid` returning `EINTR` lets
/// the main loop look at it.
static REQUESTED: AtomicI32 = AtomicI32::new(NONE);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    PowerOff,
    Reboot,
}

pub fn install_signal_handlers() {
    // Ctrl-Alt-Del sends SIGINT to init instead of resetting the machine.
    // SAFETY: a plain syscall with a constant argument.
    unsafe {
        libc::reboot(libc::LINUX_REBOOT_CMD_CAD_OFF);
    }

    for signal in [libc::SIGUSR2, libc::SIGTERM, libc::SIGINT] {
        // SAFETY: `on_signal` only stores to an atomic. No SA_RESTART, so a
        // blocking `waitpid` is interrupted and the request seen at once.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

extern "C" fn on_signal(signal: libc::c_int) {
    REQUESTED.store(signal, Ordering::SeqCst);
}

/// A power request that came in by signal, if any.
pub fn requested() -> Option<Request> {
    match REQUESTED.load(Ordering::SeqCst) {
        libc::SIGUSR2 => Some(Request::PowerOff),
        libc::SIGTERM | libc::SIGINT => Some(Request::Reboot),
        _ => None,
    }
}

/// How long a power-off after a driver crashed is given before the machine
/// is restarted instead.
const STUCK: std::time::Duration = std::time::Duration::from_secs(10);

/// Stop every process, flush the disks, and turn the machine off or restart
/// it. Never returns.
pub fn shutdown(request: Request) -> ! {
    crate::log::info(match request {
        Request::PowerOff => "powering off",
        Request::Reboot => "rebooting",
    });

    // SAFETY: plain syscalls; -1 means every process but init itself.
    unsafe {
        libc::kill(-1, libc::SIGTERM);
    }
    std::thread::sleep(std::time::Duration::from_millis(500));

    // SAFETY: as above.
    unsafe {
        libc::kill(-1, libc::SIGKILL);
    }
    // Every process gone, the data disk can be let go of cleanly.
    crate::swap::stop();
    crate::storage::unmount();
    crate::disk::detach();

    // A driver that crashed as it started left the kernel's lock on its
    // chip held, and the kernel's shutdown of each device would wait for
    // it for ever (an Inspiron's GeForce under NVIDIA's driver, #123): the
    // disks flushed and let go of above, the machine is restarted at once,
    // as SysRq's `b` does, with no device shut down. A power-off is tried
    // as ever, and restarts the same way if it has not happened after
    // `STUCK`.
    if crate::graphics::CRASHED.load(std::sync::atomic::Ordering::SeqCst) {
        // SAFETY: a plain system call.
        unsafe { libc::sync() };
        if matches!(request, Request::PowerOff) {
            std::thread::spawn(|| {
                // SAFETY: as above.
                unsafe { libc::reboot(libc::LINUX_REBOOT_CMD_POWER_OFF) };
            });
            std::thread::sleep(STUCK);
            crate::log::warn("power-off stuck after a driver crashed: restarting");
        }
        let _ = std::fs::write("/proc/sysrq-trigger", "b");
    }

    // SAFETY: as above.
    unsafe {
        libc::sync();

        libc::reboot(match request {
            Request::PowerOff => libc::LINUX_REBOOT_CMD_POWER_OFF,
            Request::Reboot => libc::LINUX_REBOOT_CMD_RESTART,
        });
    }

    // reboot() only returns on failure. PID 1 must not exit, so wait forever.
    crate::log::warn(&format!(
        "{request:?} failed: {}",
        std::io::Error::last_os_error()
    ));
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

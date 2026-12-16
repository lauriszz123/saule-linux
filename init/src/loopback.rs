//! The loopback interface, `lo`, switched on: the kernel makes every
//! network's `lo` switched off, and without it nothing listening on
//! 127.0.0.1 can be reached, nor ::1 listened on. A sign-in that waits
//! there for the browser to call back (the Epic Games Launcher's) fails,
//! as does any program that talks to another on the same computer over
//! the network.

use crate::log;
use std::os::fd::AsRawFd;

const SIOCGIFFLAGS: libc::Ioctl = 0x8913;
const SIOCSIFFLAGS: libc::Ioctl = 0x8914;
const IFF_UP: u16 = 1;

/// Switch `lo` on; the kernel gives it 127.0.0.1 and ::1 as it comes up.
pub fn up() {
    if let Err(error) = switch_on("lo") {
        log::warn(&format!("could not switch on the loopback interface: {error}"));
    }
}

fn switch_on(interface: &str) -> std::io::Result<()> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0")?;
    // struct ifreq: the name, then the flags (a short) at byte 16.
    let mut request = [0u8; 40];
    request[..interface.len()].copy_from_slice(interface.as_bytes());
    // SAFETY: both requests read and write within the 40 bytes given.
    unsafe {
        if libc::ioctl(socket.as_raw_fd(), SIOCGIFFLAGS, request.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let flags = u16::from_ne_bytes([request[16], request[17]]);
        if flags & IFF_UP != 0 {
            return Ok(());
        }
        request[16..18].copy_from_slice(&(flags | IFF_UP).to_ne_bytes());
        if libc::ioctl(socket.as_raw_fd(), SIOCSIFFLAGS, request.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run in a network of its own (`unshare -rn`), whose `lo` the kernel
    /// makes switched off as at start: a program listening on 127.0.0.1
    /// can't be reached ("network is unreachable"), and ::1 can't be
    /// listened on; both can once `lo` is switched on.
    #[test]
    fn once_lo_is_on_a_program_listening_on_127_0_0_1_is_reached() {
        if std::env::var_os("SAULE_LOOPBACK_TEST").is_none() {
            let me = std::env::current_exe().unwrap();
            let ran = std::process::Command::new("unshare")
                .args(["-rn"])
                .arg(me)
                .args(["loopback::tests::once_lo_is_on_a_program_listening_on_127_0_0_1_is_reached", "--exact"])
                .env("SAULE_LOOPBACK_TEST", "1")
                .status()
                .expect("unshare");
            assert!(ran.success());
            return;
        }
        let reached = || {
            let listening = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            std::net::TcpStream::connect(listening.local_addr().unwrap()).is_ok()
        };
        assert!(!reached(), "lo starts switched off");
        switch_on("lo").unwrap();
        assert!(reached(), "a program listening on 127.0.0.1 is reached");
        assert!(std::net::TcpListener::bind("[::1]:0").is_ok());
    }
}

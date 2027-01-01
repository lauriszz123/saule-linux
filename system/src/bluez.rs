//! Told by BlueZ that something of Bluetooth's has changed (a device came
//! or went, connected, its battery), so that how things stand is asked for
//! then and not every few seconds (#97): each time was three programs run,
//! each with a connection of its own to the bus.
//!
//! What the bus says is not read, only that it said something: the client's
//! words are asked for anew after any of it.

use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Everything BlueZ tells, and its coming and going.
const RULES: [&str; 2] = [
    "type='signal',sender='org.bluez'",
    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.bluez'",
];

pub struct Told(UnixStream);

impl Told {
    /// Listening on the bus at `socket`; None while it doesn't answer.
    pub fn at(socket: &Path) -> Option<Told> {
        let mut bus = UnixStream::connect(socket).ok()?;
        bus.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        // SAFETY: a plain system call.
        let uid = unsafe { libc::getuid() }.to_string();
        let uid: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        bus.write_all(format!("\0AUTH EXTERNAL {uid}\r\n").as_bytes()).ok()?;
        let mut answer = [0u8; 256];
        let n = bus.read(&mut answer).ok()?;
        if !answer[..n].starts_with(b"OK") {
            return None;
        }
        bus.write_all(b"BEGIN\r\n").ok()?;
        bus.write_all(&call(1, "Hello", "", &[])).ok()?;
        for (serial, rule) in (2..).zip(RULES) {
            bus.write_all(&call(serial, "AddMatch", "s", &text(rule))).ok()?;
        }
        bus.set_nonblocking(true).ok()?;
        Some(Told(bus))
    }

    /// Wait to be told, `most` at the longest. False once the bus has gone.
    pub fn wait(&mut self, most: Duration) -> bool {
        let mut fd = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let most = most.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: one pollfd, over a socket held open.
        unsafe { libc::poll(&mut fd, 1, most) };
        let mut said = [0u8; 4096];
        loop {
            match self.0.read(&mut said) {
                Ok(0) => return false,
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return e.kind() == ErrorKind::WouldBlock,
            }
        }
    }
}

/// A text as the bus takes one.
fn text(text: &str) -> Vec<u8> {
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text.as_bytes());
    out.push(0);
    out
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

/// A call to the bus itself, with `body`, which is of `signature`.
fn call(serial: u32, member: &str, signature: &str, body: &[u8]) -> Vec<u8> {
    let bus = "org.freedesktop.DBus";
    let mut fields = Vec::new();
    for (code, kind, value) in [(1, b'o', "/org/freedesktop/DBus"), (2, b's', bus), (3, b's', member), (6, b's', bus)] {
        pad(&mut fields, 8);
        fields.extend([code, 1, kind, 0]);
        fields.extend(text(value));
    }
    if !signature.is_empty() {
        pad(&mut fields, 8);
        fields.extend([8, 1, b'g', 0, signature.len() as u8]);
        fields.extend(signature.as_bytes());
        fields.push(0);
    }
    // Little-endian, a call, version 1.
    let mut out = vec![b'l', 1, 0, 1];
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(serial.to_le_bytes());
    out.extend((fields.len() as u32).to_le_bytes());
    out.extend(&fields);
    pad(&mut out, 8);
    out.extend(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    /// A bus of the test's own, where the computer has the program.
    #[test]
    fn it_waits_until_the_bus_tells_of_bluez() {
        let folder = std::env::temp_dir().join(format!("saule-bluez-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (socket, config) = (folder.join("bus"), folder.join("conf"));
        std::fs::write(
            &config,
            format!(
                "<busconfig><listen>unix:path={}</listen><policy context=\"default\"><allow send_destination=\"*\" \
                 eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                socket.display()
            ),
        )
        .unwrap();
        let daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", &format!("--config-file={}", config.display())])
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut daemon) = daemon else {
            eprintln!("skipped: no dbus-daemon");
            return;
        };
        let until = Instant::now() + Duration::from_secs(5);
        while !socket.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut told = Told::at(&socket).expect("the bus answers");
        // Its own answers to what was asked of it.
        std::thread::sleep(Duration::from_millis(300));
        assert!(told.wait(Duration::ZERO));

        let speaks = |own: &str| {
            let mut other = Told::at(&socket).unwrap();
            // The name, and no flags.
            let mut name = text(own);
            pad(&mut name, 4);
            name.extend(0u32.to_le_bytes());
            other.0.write_all(&call(9, "RequestName", "su", &name)).unwrap();
            other
        };
        let quiet = Instant::now();
        let _other = speaks("org.example");
        assert!(told.wait(Duration::from_millis(400)));
        assert!(quiet.elapsed() >= Duration::from_millis(400), "told of another's coming");
        let at = Instant::now();
        let _bluez = speaks("org.bluez");
        assert!(told.wait(Duration::from_secs(5)));
        assert!(at.elapsed() < Duration::from_secs(4), "not told of BlueZ's coming");

        let _ = daemon.kill();
        let _ = daemon.wait();
        assert!(!told.wait(Duration::from_secs(5)));
        let _ = std::fs::remove_dir_all(&folder);
    }
}

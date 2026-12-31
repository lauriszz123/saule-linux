//! saule-wayland — Linux apps' windows on Saule Linux.
//!
//! A Wayland server for the apps written for Linux desktops (GTK, Qt:
//! GNOME Web, Firefox, …) that shows each of their windows as a window of
//! the Saule display server, in which it is placed, decorated, focused
//! and closed as any Saule app's is. Wayland's own windows are drawn here
//! (`compose`) and their pixels handed over; the input the display server
//! gives each window goes to the app (`state`).
//!
//! Run as the person, by init, when Settings has Linux apps turned on: it
//! listens at `$XDG_RUNTIME_DIR/wayland-0` (`WAYLAND_DISPLAY`, which every
//! app started then is given), and ends when the display server does.
//! Settings finds it as `saule.wayland` (`saule::SERVICE`).

mod apps;
mod clipboard;
mod gpu;
mod hold;
mod links;
mod icons;
mod compose;
mod ending;
mod keys;
mod media;
mod pulse;
mod saule;
mod state;
mod x11;

use std::sync::Arc;

use smithay::reexports::wayland_server::{Display, ListeningSocket};

use state::{ClientState, State};

/// What apps started from here are told, so they come here and draw as
/// Wayland apps do rather than looking for X11.
const APP_ENV: [(&str, &str); 10] = [
    ("XDG_SESSION_TYPE", "wayland"),
    ("GDK_BACKEND", "wayland"),
    ("QT_QPA_PLATFORM", "wayland"),
    ("MOZ_ENABLE_WAYLAND", "1"),
    ("SDL_VIDEODRIVER", "wayland"),
    // No udev here to say that a game controller was connected: SDL's
    // games look in /dev/input themselves, as they do in a Flatpak, and
    // find one connected while they run.
    ("SDL_JOYSTICK_DISABLE_UDEV", "1"),
    ("CLUTTER_BACKEND", "wayland"),
    ("ELECTRON_OZONE_PLATFORM_HINT", "wayland"),
    // No accessibility bus to find: without this GTK waits for one.
    ("NO_AT_BRIDGE", "1"),
    ("GTK_A11Y", "none"),
];

/// A D-Bus session bus for the apps, which GTK and WebKit look for, at
/// `$XDG_RUNTIME_DIR/bus` (init tells every app it is there while the
/// bridge runs): where `dbus-daemon` is installed. One already answering
/// there (a desktop's own, where the bridge runs nested) is used as it
/// is; only a socket nobody answers on is replaced.
///
/// The daemon started, if one was, and whether there is a bus at all.
fn session_bus() -> (Option<std::process::Child>, bool) {
    let daemon = std::path::Path::new("/usr/bin/dbus-daemon");
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return (None, false);
    };
    let socket = std::path::Path::new(&runtime).join("bus");
    let address = format!("unix:path={}", socket.display());
    if std::os::unix::net::UnixStream::connect(&socket).is_ok() {
        // SAFETY: before any thread is started.
        unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address) };
        return (None, true);
    }
    if !daemon.exists() {
        return (None, false);
    }
    let _ = std::fs::remove_file(&socket);
    // Its settings, of our own: the system has the system bus's only.
    // Anything the person runs may talk to anything else they run, and
    // a service installed with an app (Flatpak's portals) is started
    // when it is first asked for.
    let config = std::path::Path::new(&runtime).join("saule-bus.conf");
    let written = std::fs::write(
        &config,
        format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
             <busconfig>\n  <type>session</type>\n  <listen>{address}</listen>\n\
             \x20 <standard_session_servicedirs/>\n\
             \x20 <auth>EXTERNAL</auth>\n  <policy context=\"default\">\n\
             \x20   <allow send_destination=\"*\" eavesdrop=\"true\"/>\n\
             \x20   <allow eavesdrop=\"true\"/>\n    <allow own=\"*\"/>\n  </policy>\n</busconfig>\n"
        ),
    );
    if written.is_err() {
        return (None, false);
    }
    let child = std::process::Command::new(daemon)
        .args(["--nofork", "--nopidfile"])
        .arg(format!("--config-file={}", config.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn();
    let Ok(child) = child else {
        return (None, false);
    };
    // SAFETY: before any thread is started.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address) };
    (Some(child), true)
}

fn main() {
    // `saule-wayland --open ID [LINK]`: the app ID opened by the bridge
    // that is running, with a link of its own to open (`links.rs`), which gives it what it needs to come there. What the window
    // manager's search has init run, as the person, for a Linux app found.
    let args: Vec<String> = std::env::args().collect();
    if let [_, flag, id, link @ ..] = args.as_slice() {
        if flag == "--open" {
            let link = link.first().map(String::as_str);
            std::process::exit(if saule::open_in_running(id, link) { 0 } else { 1 });
        }
    }
    // `saule-wayland --media BUS BUTTON`: a Linux app's play, pause, next
    // or previous pressed in the window manager's Now Playing (or a key),
    // which init runs as the person (`media.rs`).
    if let [_, flag, bus, button] = args.as_slice() {
        if flag == "--media" {
            if let Err(e) = media::send(bus, button) {
                eprintln!("saule-wayland: {e}");
                std::process::exit(1);
            }
            return;
        }
    }
    if let Err(e) = run() {
        eprintln!("saule-wayland: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut display = Display::<State>::new().map_err(|e| format!("no Wayland display: {e}"))?;
    let dh = display.handle();
    let listener = ListeningSocket::bind("wayland-0")
        .or_else(|_| ListeningSocket::bind_auto("wayland", 1..10))
        .map_err(|e| format!("could not listen: {e}"))?;
    let name = listener
        .socket_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wayland-0".into());
    let mut saule = saule::Display::connect()?;
    let layouts = saule.layouts();

    // On the graphics chip, where it is one Linux apps can draw on; else
    // on the processor (`gpu.rs`).
    let device = match saule.gpu() {
        Some((imports, major, minor, es)) if gpu::capable(imports, major, minor, es) => gpu::render_device(),
        _ => None,
    };
    let drawing: &[(&str, &str)] = if device.is_some() { &[] } else { &gpu::CPU_ENV };
    match &device {
        Some((_, path)) => eprintln!("saule-wayland: Linux apps draw on the graphics chip ({})", path.display()),
        None => eprintln!("saule-wayland: Linux apps draw on the processor"),
    }
    gpu::tell_init(drawing);

    // SAFETY: before any thread is started; nothing else reads the
    // environment meanwhile.
    unsafe {
        std::env::set_var("WAYLAND_DISPLAY", &name);
        for (key, value) in APP_ENV.iter().chain(drawing) {
            std::env::set_var(key, value);
        }
    }

    let (bus, there) = session_bus();
    if there {
        media::watch();
    }

    let mut state = State::new(&dh, saule, &layouts, device.map(|(dev, _)| dev));
    // Xwayland's events, and its window manager's (`x11.rs`).
    let mut events = smithay::reexports::calloop::EventLoop::<State>::try_new()
        .map_err(|e| format!("no event loop: {e}"))?;
    eprintln!("saule-wayland: listening at {name} (keyboard: {})", if layouts.is_empty() { "us" } else { &layouts });

    let mut seen = Vec::new();
    let mut told = std::time::Instant::now() - std::time::Duration::from_secs(60);
    let mut ended = std::time::Instant::now();
    loop {
        if told.elapsed() >= std::time::Duration::from_secs(5) {
            told = std::time::Instant::now();
            apps::tell(&mut seen);
        }
        let mut fds: Vec<libc::pollfd> = Vec::new();
        let mut watch = |fd: i32| fds.push(libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        {
            use std::os::fd::AsRawFd;
            watch(listener.as_raw_fd());
            watch(display.backend().poll_fd().as_raw_fd());
            watch(events.as_raw_fd());
        }
        for fd in state.display.fds() {
            watch(fd);
        }
        for fd in state.reading_fds() {
            watch(fd);
        }
        // SAFETY: `fds` is an array of `fds.len()` pollfds over descriptors
        // this process holds open.
        unsafe {
            libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, state.wait_ms());
        }

        while let Ok(Some(stream)) = listener.accept() {
            if let Err(e) = dh.clone().insert_client(stream, Arc::new(ClientState::default())) {
                eprintln!("saule-wayland: a client could not be taken in: {e}");
            }
        }
        if let Err(e) = events.dispatch(Some(std::time::Duration::ZERO), &mut state) {
            eprintln!("saule-wayland: {e}");
        }
        if let Err(e) = display.dispatch_clients(&mut state) {
            eprintln!("saule-wayland: {e}");
        }

        state.display.pump();
        for (key, said) in state.display.take() {
            state.said(key, said);
        }
        state.pinch_due();
        state.configure_due();
        state.hold_due();
        let windows = state.windows.len();
        for (id, link) in state.display.service(windows).opened {
            // X11 apps' server, with the first app: it may be one.
            x11::start(&mut state, &events.handle(), drawing);
            if !apps::open(&id, link.as_deref()) {
                eprintln!("saule-wayland: could not open {id}");
            }
        }
        state.read_copies();
        if ended.elapsed() >= std::time::Duration::from_secs(1) {
            ended = std::time::Instant::now();
            state.end_windowless();
        }
        state.present();
        let _ = display.flush_clients();

        if state.display.gone() {
            eprintln!("saule-wayland: the display server has gone");
            if let Some(mut bus) = bus {
                let _ = bus.kill();
            }
            return Ok(());
        }
        // Children that ended: not left as zombies.
        // SAFETY: a plain system call.
        while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
    }
}

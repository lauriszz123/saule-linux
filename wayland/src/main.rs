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

mod appearance;
mod apart;
mod apps;
mod asks;
mod awake;
mod body;
mod clipboard;
mod compose;
mod cursors;
mod documents;
mod drag;
mod ending;
mod folders;
mod formats;
mod foreign;
mod frame;
mod frames;
mod gpu;
mod held;
mod hold;
mod icons;
mod keys;
mod links;
mod look;
mod media;
mod notices;
mod openers;
mod pictures;
mod popups;
mod pulse;
mod quitting;
mod saule;
mod scale;
mod secrets;
mod sound_gate;
mod state;
mod status;
mod touch;
mod tray;
mod typing;
mod unfinished;
mod wake;
mod x11;
mod x11_drag;
mod x11_out;
mod x11_server;

use std::sync::Arc;

use smithay::reexports::wayland_server::{Display, ListeningSocket};

use state::{ClientState, State};

/// What apps started from here are told, so they come here and draw as
/// Wayland apps do rather than looking for X11.
const APP_ENV: [(&str, &str); 14] = [
    // Flatpak's apps too, for "Open With" and its like.
    ("XDG_DATA_DIRS", "/var/lib/flatpak/exports/share:/usr/local/share:/usr/share"),
    // Which desktop this is. Chromium, and Electron's apps with it, choose
    // where to keep passwords by this alone, and with none they know have
    // nowhere (`secrets.rs`). GNOME's own name promises more than is here:
    // Zoom looks for GNOME's keyboard settings by it, and ends without.
    ("XDG_CURRENT_DESKTOP", "Saule:Pantheon"),
    ("XDG_SESSION_TYPE", "wayland"),
    // X11 second, for an app that carries its own GTK or Qt without
    // Wayland: named Wayland alone, a Qt app like that ends at once.
    ("GDK_BACKEND", "wayland,x11"),
    ("QT_QPA_PLATFORM", "wayland;xcb"),
    // Qt's own reader of KDE's settings, which `look.rs` writes.
    ("QT_QPA_PLATFORMTHEME", "kde"),
    ("KDE_SESSION_VERSION", "6"),
    ("MOZ_ENABLE_WAYLAND", "1"),
    // SDL 3's variable. SDL 2's, SDL_VIDEODRIVER, is left alone: a game
    // carries an SDL of its own, many without Wayland, and those before
    // 2.0.22 take one name alone and end where they have no such driver.
    // Left alone they draw for X11, as on any other desktop.
    ("SDL_VIDEO_DRIVER", "wayland,x11"),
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
    // Anything the person runs may talk to anything else they run, but not
    // listen to what others say: a password goes by here (`secrets.rs`). And
    // a service installed with an app (Flatpak's portals) is started
    // when it is first asked for.
    let config = std::path::Path::new(&runtime).join("saule-bus.conf");
    let written = std::fs::write(
        &config,
        format!(
            "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \
             \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
             <busconfig>\n  <type>session</type>\n  <listen>{address}</listen>\n\
             \x20 <standard_session_servicedirs/>\n  <servicedir>{}</servicedir>\n\
             \x20 <auth>EXTERNAL</auth>\n  <policy context=\"default\">\n\
             \x20   <allow send_destination=\"*\"/>\n    <allow own=\"*\"/>\n\
             \x20   <allow receive_type=\"method_call\"/>\n\
             \x20   <allow receive_type=\"method_return\"/>\n\
             \x20   <allow receive_type=\"error\"/>\n\
             \x20   <allow receive_type=\"signal\"/>\n\
             \x20   <deny send_destination=\"org.freedesktop.DBus\" \
             send_interface=\"org.freedesktop.DBus.Monitoring\"/>\n  </policy>\n</busconfig>\n",
            // Last, so that the ones installed come before it.
            appearance::named_in(std::path::Path::new(&runtime)).display()
        ),
    );
    if written.is_err() {
        return (None, false);
    }
    let mut command = std::process::Command::new(daemon);
    command
        .args(["--nofork", "--nopidfile"])
        .arg(format!("--config-file={}", config.display()))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null());
    // Not the bridge: it starts programs the bridge knows nothing of.
    let child = match apart::start(&mut command, &apart::part("bus")) {
        Ok(child) => child,
        Err(error) => {
            eprintln!("saule-wayland: no session bus: {error}");
            return (None, false);
        }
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
    if std::path::Path::new(&args[0]).file_name().is_some_and(|name| name == "Xwayland") {
        eprintln!("saule-wayland: no Xwayland: {}", x11_server::stand_in(&args[1..]));
        std::process::exit(1);
    }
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
    // `saule-wayland --icon PICTURE OUT.png`: an SVG drawn, for `pkg face`.
    if let [_, flag, picture, out] = args.as_slice() {
        if flag == "--icon" {
            let drawn = icons::draw(picture.as_ref(), out.as_ref());
            std::process::exit(if drawn.is_some() { 0 } else { 1 });
        }
    }
    if let Err(e) = run() {
        eprintln!("saule-wayland: {e}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    apart::take();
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
        awake::watch();
        secrets::watch();
        notices::watch();
    }

    folders::name();

    // Sound for apps that play through PulseAudio (`pulse.rs`).
    pulse::listen();

    let mut state = State::new(&dh, saule, &layouts, device.map(|(dev, _)| dev));
    // Xwayland's events, and its window manager's (`x11.rs`).
    let mut events = smithay::reexports::calloop::EventLoop::<State>::try_new()
        .map_err(|e| format!("no event loop: {e}"))?;
    eprintln!("saule-wayland: listening at {name} (keyboard: {})", if layouts.is_empty() { "us" } else { &layouts });

    state.server.listen();
    if there {
        state.status.start();
    }

    let mut seen = Vec::new();
    let mut there_are = apps::Watch::new();
    let mut ended = std::time::Instant::now();
    loop {
        if there_are.due() {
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
        for fd in state.unfinished.fds() {
            watch(fd);
        }
        if let Some(fd) = state.x11.fd() {
            watch(fd);
        }
        if let Some(fd) = state.drag.reading_fd() {
            watch(fd);
        }
        watch(wake::MAIN.fd());
        if let Some(fd) = there_are.fd() {
            watch(fd);
        }
        if let Some(fd) = state.status.fd() {
            watch(fd);
        }
        if let Some(fd) = state.server.fd() {
            watch(fd);
        }
        if let Some(fd) = state.looks.fd() {
            watch(fd);
        }
        // Whichever is first; -1 is never.
        let wait = [state.wait_ms(), there_are.wait_ms()].into_iter().filter(|ms| *ms >= 0).min().unwrap_or(-1);
        // SAFETY: `fds` is an array of `fds.len()` pollfds over descriptors
        // this process holds open.
        unsafe {
            libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, wait);
        }

        wake::MAIN.heard();

        while let Ok(Some(stream)) = listener.accept() {
            state.take_clipboard();
            state.look_wanted();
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

        state.unfinished_due(&dh);
        state.display.pump();
        for (key, said) in state.display.take() {
            state.said(key, said);
        }
        state.pinch_due();
        state.configure_due();
        state.hold_due();
        state.look_due();
        state.frames_due();
        let windows = state.windows.len();
        let service = state.display.service(windows);
        for id in service.raised {
            state.raise(&id);
        }
        for (id, link) in service.opened {
            // Before the first app looks for them (`cursors.rs`).
            if let Some(home) = std::env::var_os("HOME") {
                if let Err(e) = cursors::install(std::path::Path::new(&home)) {
                    eprintln!("saule-wayland: apps have no pointers of ours: {e}");
                }
            }
            // And what it is to look like (`look.rs`).
            state.looks.opening();
            // It may be running: its window comes forward, or another it
            // shows itself. (Electron's apps ask for that, but with nothing
            // that says the person wanted it.)
            state.raise(&id);
            // An X11 app's display: it may be installed by now.
            state.server.listen();
            if !apps::open(&id, link.as_deref()) {
                eprintln!("saule-wayland: could not open {id}");
            }
        }
        if crate::notices::wanted() {
            state.display.follow();
        }
        state.drag_due();
        x11_server::start_due(&mut state, &events.handle(), drawing);
        if state.x11.ended {
            state.x11_ended(&events.handle());
        }
        state.x11_due();
        state.status_due();
        state.x11_idle_due(&events.handle());
        if let Some(gone) = state.server.gone.take() {
            let _ = display.backend().dispatch_single_client(&mut state, gone.id());
        }
        state.awake_due();
        state.read_copies();
        state.quits_due();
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

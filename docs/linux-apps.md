# Linux apps

Apps made for Linux desktops (GTK, Qt: foot, Firefox, GIMP) draw
through Wayland, which the display server does not speak; `wayland/` does. It is
a Wayland server whose every window is a window of the Saule display
server: placed, decorated, focused and closed as a Saule app's is.

- Settings › Linux Apps turns it on. The window manager asks init
  (`linux-apps on`, see `init/src/launcher.rs`), which runs
  `/bin/saule-wayland` as the person, starts it again if it fails, and
  from then on gives every app `WAYLAND_DISPLAY` and the rest
  (`BRIDGE_ENV`), so what is started from a terminal finds it.
- Each toplevel's surfaces and popups are drawn into one frame the size
  of its window geometry (`compose.rs`) and handed over as shared memory;
  input comes back per window and goes to the surface under the pointer
  or with the keyboard (`state.rs`). The keymap is the window manager's
  layout, so apps type what the keyboard says. Apps are told they are
  tiled and to leave their title bars to the window manager.
- The clipboard is the display server's, both ways, for Wayland and X11
  apps alike (`clipboard.rs`): text only. A D-Bus session bus
  runs beside it, which GTK and WebKit look for.
- Spotlight finds the installed apps (their desktop entries) and opens
  them, through the bridge's own service, `saule.wayland`.
- An app's own links (`claude://…`, which a sign-in in Web ends with) go
  to the app whose desktop entry takes them
  (`MimeType=x-scheme-handler/claude;`). The bridge says which there are
  in `/tmp/saule-linux-links` (`links.rs`); Web asks before it opens one,
  `open claude://…` in Terminal does not. The window manager passes the
  link on through init and brings the app's window to the front.

- Apps that draw only for X11 (Dolphin's Flatpak, Wine, older games) get
  an X server, Xwayland, started with the first app opened rather than at
  start-up (`x11.rs`). Its windows are windows like the rest; menus are
  drawn in the window they belong to.
- Sound for Flathub apps, whose sandbox reaches it only through
  PulseAudio: a PulseAudio server is started as the first app opens and
  stopped a minute after the last (`pulse.rs`). Apps also get shared
  memory (`/dev/shm`) and FUSE, which Flatpak's apps expect.

Apps are found in the App Store: every app on Flathub and every desktop
app in Ubuntu's archive, an app once (`system/src/store/`). `.deb` files
and AppImages open from Files. From a terminal, `sudo pkg install foot`. With libva (what plays video on the
graphics chip) comes the chip's driver, `i965-va-driver`, which Ubuntu
only recommends (`pkg/src/resolve.rs`, `COMPANIONS`). Ubuntu's `firefox` package is only a
snap's stub and does not work. What is not there yet: popups reaching
past their window are cut off at its edge, and an app's own cursor
pictures are shown as the arrow.

An app that is not in Ubuntu's archive (Claude, Chrome, Visual Studio Code)
is kept up to date from its maker's own: the one its package registers, or
one written into `/etc/apt/sources.list.d` as the maker's instructions say
(`pkg/src/sources.rs`). Such an archive is read over HTTPS only, and gives
only packages Ubuntu's does not have. New versions show in Software Update
like any other. `apt` and `apt-get` pass the usual commands on to `pkg`.

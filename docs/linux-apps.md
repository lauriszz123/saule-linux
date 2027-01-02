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
- Each toplevel's surfaces are drawn into one frame the size
  of its window geometry (`compose.rs`) and handed over as shared memory;
  input comes back per window and goes to the surface under the pointer
  or with the keyboard (`state.rs`). The keymap is the window manager's
  layout, so apps type what the keyboard says. Apps are told they are
  tiled and to leave their title bars to the window manager.
- Menus, lists and tooltips are windows of their own over the app's
  (`popups.rs`), so they reach past it and stay on the screen; an app's own
  pointer pictures are shown, scaled as the screen is (`cursors.rs`).
- The clipboard is the display server's, both ways, for Wayland and X11
  apps alike (`clipboard.rs`): text, and files as Files has them. Pictures
  and formatted text stay with the app and are asked of it by the Linux app
  that pastes; pictures are given to the clipboard history as well
  (`pictures.rs`).
- Dragging (`drag.rs`): among Linux apps anything, as Wayland does it.
  Files dragged out of one are carried by the window manager, and those
  dragged over one are offered to it, by XDND to X11 apps (`x11_drag.rs`).
  So are files dragged out of an X11 app's window (`x11_out.rs`): text and
  pictures dragged there stay with the app.
- A Flatpak that may not read the folder of files let go on it, or pasted
  in it, is given them by the document portal (`documents.rs`). Between two
  Wayland apps the files go straight from one to the other, and the app
  they come from does the same, as GTK's and Qt's do.
- Command+Q ends an app, its item in the bar too (`quitting.rs`): its own
  Ctrl+Q first, then its windows closed. One that asks something is left
  to ask. One that does neither within five seconds (Spotify's sign-in,
  Zoom) is told to end (SIGTERM), what it had started with it; only one
  that answers nothing eight seconds later is stopped. Command+W and the red
  button leave an app with an item running.
- A finger is a finger to an app that takes touches (`touch.rs`), and the
  pointer to any other; a text field asks for the on-screen keyboard and
  has what is typed there that no key has (`typing.rs`).
- A D-Bus session bus runs beside it, which GTK and WebKit look for.
- Spotlight finds the installed apps (their desktop entries) and opens
  them, through the bridge's own service, `saule.wayland`.
- An app's own links (`claude://…`, which a sign-in in Web ends with) go
  to the app whose desktop entry takes them
  (`MimeType=x-scheme-handler/claude;`). The bridge says which there are
  in `/tmp/saule-linux-links` (`links.rs`); Web asks before it opens one,
  `open claude://…` in Terminal does not. The window manager passes the
  link on through init and brings the app's window to the front.
- A file no app here opens (a film, an `.odt`) goes the same way, to the
  app whose desktop entry says its kind (`MimeType=video/mp4;`). Which
  end of a name is which kind is shared-mime-info's to say; the bridge
  puts both together in `/tmp/saule-linux-files` (`openers.rs`), which
  Files and `open` read. The person's own choice (`mimeapps.list`) comes
  first, then the apps that were installed, then those the system comes
  with. Files offers the others as "Open in …".

- Apps that draw only for X11 (Dolphin's Flatpak, Wine, older games) get
  an X server, Xwayland. The bridge listens for them itself, and starts
  it with the first that comes, ending it a minute after the last has gone
  (`x11_server.rs`). Its windows are windows like the rest (`x11.rs`).
- Sound for apps that play through PulseAudio alone (Flathub's, whose
  sandbox has nothing else, Mozilla's Firefox, Audacity): the first app to
  connect to PulseAudio's socket has the server started, and it leaves a
  minute after the last has gone (`pulse.rs`). The socket is the bridge's,
  which passes the sound on, and has an app that records asked about
  (`sound_gate.rs`). Apps also get shared
  memory (`/dev/shm`) and FUSE, which Flatpak's apps expect.

## Their windows and their look

A window has the window manager's corners, border and shadow, and one set
of window buttons: the window manager's.

- An app that leaves its title bar to the desktop has the window
  manager's.
- An app that draws a bar of its own (GNOME's, Chrome, VS Code, Claude)
  keeps it. It is told to have its window buttons at the left
  (`look.rs`; on X11 by XSETTINGS, `x11.rs`), and what it drew is looked at for them (`frame.rs`,
  `frames.rs`): where three stand there, the window manager draws its own
  over them, the app's covered with the bar's colour (saule-wm's
  `BarCover`), and takes a double click on the bar as it does on its own.
  Which app it is does not matter, only what it drew. What was found is
  kept by app for its next window.
- An app written right to left mirrors its bar, and has Saule's buttons at
  the right; one written the other way than Saule itself has them where
  its own bar begins.
- A bar whose buttons are somewhere else, or not there, has a whole title
  bar over it. So have they all with the themes Slate and Retro, where the
  apps are told to draw no buttons, as they are on a tablet.
- Dialogs open over the middle of their window and go with it; one with
  no buttons, or a splash screen, is shown bare.
  A file chooser of the portal is over the window of the app that asked
  for it, and has no Dock item of its own (`foreign.rs`: both versions of
  `xdg-foreign`, as GTK knows the first alone and KDE the second).

On a tablet and a phone an app fills the screen under the status bar, with
no window buttons, and its dialogs are sheets over it (saule-wm's
`TabletSheets`). One that keeps wider than the screen is given its width
and drawn smaller, all of it on the screen (`AppFit`). A window of a size
of its own with no app behind it, a question or a message, is a panel in
the middle (`TabletSmall`).

Inside, apps follow light and dark, the accent colour, the font, Reduce
Motion and Increase Contrast, and change as Settings does. The window
manager writes them to `/tmp/saule-look`; the bridge reads that when the
first app opens, and passes it on in the ways toolkits have, all files
or one D-Bus signal: dconf's settings and a style sheet for GTK 3 and 4,
`kdeglobals` for Qt, and the desktop portal's settings for libadwaita,
Flatpaks, Chrome, Firefox and Electron, which the bridge answers for
(`appearance.rs`). GTK 4 asks the portal and nothing else: until one is
installed, with Flatpak, the bridge has its name and answers for the
settings. Files the person wrote are left alone. An app with
colours of its own follows light and dark only. With more contrast GTK
is given its own high-contrast sheets, in a theme with `HighContrast` in
its name, which Chromium and Firefox go by. GNOME's own setting for it
stays off: with it on, GTK puts a light theme of GNOME's in place of
every other.

## Dates, times and numbers

An app from Linux is told to write dates, times, numbers, money and paper
sizes as the country does that was chosen in the installer, or since in
Settings under Language & Region: `LC_TIME`, `LC_NUMERIC`, `LC_MONETARY`,
`LC_PAPER` and `LC_MEASUREMENT` name its locale (`lt_LT.UTF-8`). The
apps' language stays as it is (`LANG`, `LC_MESSAGES`), and so do the names
of months and days: `saule-system` makes the locale itself, from Ubuntu's
`locales` and with English words (`system/src/region.rs`), in
`/usr/lib/locale`, a few megabytes for the one country. Until it is there,
and for a country without one, apps are told nothing.

Only the bridge tells them, as it opens them (`wayland/src/formats.rs`):
the Terminal and the system's own programs are not told, and apps with a
shell in them (terminals, and what programs are written in) keep the point
in numbers, as scripts read them. An app from Flathub sees the locales of
its runtime, not the system's: the country's language is added to those
Flatpak downloads, at its next update, and the app is told once it is
there. The names of months are then the runtime's.

## What they ask of the desktop

The bridge answers on the apps' session bus what a desktop's daemons
would, each from a thread that waits on the bus alone:

- Passwords and sign-ins (`org.freedesktop.secrets`, `secrets.rs`): what
  libsecret, Chromium and Electron keep them through. Each app finds only
  its own (see [Security](security.md)). Chromium chooses
  where to keep them by `XDG_CURRENT_DESKTOP` alone, which is
  `Saule:Pantheon` for that (`APP_ENV`: GNOME's own name has apps look for
  settings only GNOME has), and through libsecret, which `pkg`
  installs with NSS for apps that do not name it.
- Notifications (`org.freedesktop.Notifications`, `notices.rs`): shown by
  the window manager as every app's are, their buttons too; one clicked
  brings its app forward.
- The screen kept on, or the computer awake (`awake.rs`), and what plays
  (`media.rs`).
- Items for the bar (`org.kde.StatusNotifierWatcher`, `tray.rs`): shown at
  the bar's right with their menus (`status.rs`). An app with one is not
  ended as its last window closes. X11's older way (XEmbed) is not there:
  a menu there is the app's own window, which closes as the pointer is
  pressed anywhere on X's screen, and a press outside X11's windows is
  never heard of there. Apps are told that there is no such bar, and keep
  their window (Java), or show a small one for it (Wine).

With nothing happening, nothing here runs: the main loop waits until it is
told, with a time to wake only where something is due (`State::wait_ms`).

Choosing files and opening links from a sandbox is xdg-desktop-portal's,
with GTK's windows (`rootfs/etc/xdg-desktop-portal/saule-portals.conf`),
installed with the apps that need it.

Of the system they find `/dev/fd`, `/etc/mtab` and `/etc/machine-id`
(`init/src/mounts.rs`, `machine_id.rs`), room for as many open files and
watched folders as an editor or a game asks for (`SETTINGS`,
`allow_open_files`), and in `/etc/passwd` the home on the disk: Java takes
the home from there, not from `HOME`, and what it kept in `/home` was gone
with a restart (`person.rs`). An app opened from its icon has `TERM=dumb`,
as it has no terminal, and `SAULE_APP`, the name of its entry, by which its
windows are told where they do not say themselves (`apps.rs`). Which
folder is Downloads, and which Documents, they read in
`~/.config/user-dirs.dirs` (`folders.rs`). Letters of scripts the system's
own font has none of come from Noto (`config/packages.list`).

`pkg` runs no install scripts. What Ubuntu's leave behind it makes itself
(`pkg/src/after.rs`): the caches, and the certificates HTTPS is checked
against, with Java's store of them (`certificates.rs`). A script is read
for what is certain in it (`script.rs`): links to commands, alternatives,
settings, icons and kinds of files.

## Finding them

Apps are found in the App Store: every app on Flathub and every desktop
app in Ubuntu's archive, an app once (`system/src/store/`). `.deb` files
and AppImages open from Files. From a terminal, `sudo pkg install foot`. With libva (what plays video on the
graphics chip) comes the chip's driver, `i965-va-driver`, which Ubuntu
only recommends (`pkg/src/resolve.rs`, `COMPANIONS`). Ubuntu's `firefox` package is only a
snap's stub and does not work.

On a tablet or phone the home screen has every app with a window of its
own, whichever way it was installed; those that came with the system's
tools (mpv) are found by search.

What an older `pkg` installed without its install script's work is put
right once, by itself, after an update of the system (`pkg mend`,
`pkg/src/mend.rs`; the service runs it, and again later where there was no
network).

A Windows program (`.exe`, `.msi`) opens with Wine, where that is
installed. Ubuntu's package has no entry for it, so the image has one that
counts only while Wine is there (`rootfs/usr/share/applications/wine.desktop`,
`TryExec`). The window manager asks the first time each program is opened,
and again when the file has changed (`WindowsPrograms.sau`).

An app that is not in Ubuntu's archive (Claude, Chrome, Visual Studio Code)
is kept up to date from its maker's own: the one its package registers, or
one written into `/etc/apt/sources.list.d` as the maker's instructions say
(`pkg/src/sources.rs`). Such an archive is read over HTTPS only, and gives
only packages Ubuntu's does not have. New versions show in Software Update
like any other. `apt` and `apt-get` pass the usual commands on to `pkg`.

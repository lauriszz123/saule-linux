# Security

The plan follows macOS (see ROADMAP.md, "Security"). Today:

- **Only init is root.** The session runs as an ordinary account,
  `display`, the way macOS runs its WindowServer as `_windowserver`. It
  can use the screen and input devices, through the `video` and `input`
  groups, and its own home, but it can't write system files or read other
  accounts'.
- **Apps are not the window manager's children.** It asks init for one
  (a file dropped in `/run/saule/launcher/requests`, a folder that is its
  account's alone, so the kernel says who is asking), and init starts it
  as the person's account: in neither `video` nor `input`, so it can't
  read the keyboard or the screen behind the window manager's back, and
  with none of the window manager's open files or environment. Only a
  program in `/bin/apps` is started. The apps reach the window manager
  through its services, sockets in `/run/saule/services`: init lets the
  person's account connect to them and nobody but the session publish
  there. They draw with the graphics chip through its render device
  (`render`), which shows nothing on any screen, and play sound
  (`audio`).
- **No way back to root:** the session starts with `no_new_privs`, so
  even a set-uid program can't raise it.
- **It fails closed:** if the account is missing, the session doesn't start
  as root instead. `saule.user=root` has to be passed on purpose.
- The debug shell (`DEBUG=1`) is root, as a debugging tool.
- **Root goes no further in a home than its owner could.** Init makes the
  home ready before each app (`Pictures`, `.cache`, the settings it starts
  with), and saule-system reads apps' logs for a report. An app can put a
  link where any of those is, so both take on the person's own reach for
  it (`setfsuid`: `Reach` in `init/src/account.rs` and
  `system/src/files.rs`): a link leads no further than its maker may go.
- **`/data/system` is root's**: the installed programs, the Wi-Fi
  passwords, the swap. The session writes in `/data/system/session` alone
  (the computer's name, its time zone).
- **What the kernel leaves open unless told** is set as init starts
  (`init/src/mounts.rs`): in `/tmp` nobody is led through another's link
  or into another's file, and the kernel's messages are root's to read.
- **`sudo`** (`sudo/`) asks for the person's password and remembers it for
  five minutes in that one terminal window. Wrong ones wait longer each
  time, one at a time, however many ask. Where the file it is checked
  against can't be read, the answer is no.
- **What is installed is signed.** An update by the system's maker
  (Ed25519), and read again only as it was checked, a piece at a time
  (`install/src/checked.rs`): it lies in a folder apps can write in.
  Ubuntu's packages by Ubuntu: `pkg` takes a list only with the signature
  of one of Ubuntu's keys (`pkg/src/signed.rs`, `config/ubuntu-archive.gpg`),
  and each package by the hash its list gives. Flathub's by Flathub's key.
  A maker's own archive (Chrome, Claude, Visual Studio Code) is trusted by
  HTTPS alone.

- **The password is root's to read.** What is kept of it is in a file the
  session can't open; the session asks whether a password is right and is
  told yes or no (see [Logging in](logging-in.md)).

## Which app is asking

Every app runs as the person's account, so the account says nothing about
which one a request is from, and a window's name or a program's arguments
are the app's own to choose. Init puts each app it starts in a control
group of its own under `/sys/fs/cgroup/app` (`init/src/apart.rs`), with
all it starts after, and root alone can move a process to another:

| Group | What is in it |
|---|---|
| `saule.NAME-N` | one of the system's apps, `/bin/apps/NAME` |
| `linux.ENTRY-N` | an installed Linux app, by its desktop entry |
| `home.ENTRY-N` | one whose desktop entry is in the person's home |
| `part.NAME-N` | no app: `bridge` (the Wayland bridge), `bus` (the session bus and what it starts), `sound`, `search` |

A command in the Terminal is the Terminal's. The Wayland bridge starts
Linux apps, and asks init for each one's group over a line init gave it;
it can name a Linux app's or a part's, never one of the system's. An app
that can't be put in its group is not started. An app with a second entry
that no list shows, for its links (`code-url-handler`), is one app
(`known_as` in `wayland/src/apps.rs`).

A service finds who is calling by the process the kernel names at the
other end of the socket, and that process's group: the window manager
(`src/service/Callers.sau`), the session bus's services
(`wayland/src/apart.rs`), saule-system (`microphone.rs`).

**Changing the computer** is for Settings, App Store and Files:
installing, removing and updating apps and the system, the password, the
name, the network, Bluetooth, the clock, the displays and the settings.
Erasing a drive is for those and Disk Utility, which may do nothing else
of these. The window manager answers any other app's call with an error
and does nothing. `sudo` in the Terminal is apart from this: it has the
person's password.

**What an app was allowed** is saule-system's to keep (`permissions.rs`,
`/data/account/permissions`, root's alone): the microphone, pictures of
the screen, the camera, and a controller that works as the keyboard and
mouse, each yes or no for an app, or not asked yet. Settings reads and
changes them through the window manager (Privacy & Security); an app can
learn its own.

**The question** is the window manager's (`src/wm/AppAsks.sau`): which app,
with the name and icon of its entry, and what it would do. It comes up the
first time an app uses one of these, one question at a time; either answer
is kept. Put away unanswered, as by the screen's lock, it is a no for that
once, and comes up the next time. What may be asked for, and who holds it
back meanwhile:

| | Held back by | Until the answer |
|---|---|---|
| The camera (`/dev/video*`, `/dev/media*`) | init, `gate.rs` | the app waits in its `open` |
| The microphone, by ALSA (`/dev/snd/pcm*c`) | init, `gate.rs` | the app waits in its `open` |
| The microphone, or what other apps play, by PulseAudio | the Wayland bridge, `sound_gate.rs` | the app records silence |
| A controller as keyboard and mouse (`/dev/uinput`) | init, `gate.rs` | the app waits in its `open` |
| Pictures of the screen | the window manager | the app's request waits |

- Init has the kernel hold the opening of those devices back (fanotify's
  `FAN_OPEN_PERM`, with `scripts/patches/linux-*-fanotify-device-openings.patch`)
  and looks up the app by its group. Nothing but those devices is marked,
  and no file. It tries the kernel as it starts: where that does not hold
  an opening back, the devices stay root's.
- No app waits for good. Init and the window manager speak by two files in
  `/run/saule/gate`; a question the window manager does not take up, or
  stops speaking of for eight seconds, or was asking as it ended, is
  refused that once. Of one app at most 16 openings wait, and of all 160;
  what is over is refused at once.
- The system's own sound is never asked about, nor the window manager's
  pictures and recordings.
- PulseAudio's server is reached through the bridge alone. An app connects
  to the usual socket; the bridge knows which app that is, and lets it load
  nothing into the server.
- Turned off in Settings, a recording by PulseAudio is silent at once. A
  device an app has open stays open until it closes it.

**Passwords apps keep** (the Secret Service, `wayland/src/secrets.rs`): each
app finds only what it kept itself. They are in `/data/account/passwords`,
root's alone, which init reads and writes for the bridge. They are not
encrypted.

Those from before were in one file in the person's home, which said of none
whose it was. They are taken in. One that names its app, where one app alone
has that name, is that app's. Any other is nobody's until an app looks for
it (`old_secrets.rs`):

- The app gets it as a locked item, and the window manager asks. One search
  is one question, however many it fits. An app that says nothing of what it
  looks for is told of none.
- An app that supports the service's prompts waits for the answer. Any other
  goes on without, and finds the password the next time it looks.
- Allowed, it is that app's alone. Refused, that is kept with it: the app
  is asked about it no more, and another may be. An app that was refused is
  asked about no other old password until the system starts again.
- Settings › Privacy & Security › Saved Passwords lists the apps that were
  refused, without saying which password, and lets one ask again. That an app
  was refused is kept with the other answers (`system/src/permissions.rs`);
  with no refusal there, what is kept beside the passwords is over.

**An older version of the system** that starts again after this one (the
stick's Repair takes an update back) knows that file alone. So init keeps it
where it was, with all the passwords, and mounts an empty file over it before
any app starts (`init/src/older.rs`): only root can see what is under it. What
the older version saves replaces the file, and with it a mark that only root
can make. This version, started again, finds no mark and takes in what it has
not got. Nothing it has is changed or deleted by that: a password changed on
the older version is one more, and a new one is asked about as above.

**An app's memory is its own.** A program can look into one it started, as
a debugger does, and into no other (`kernel.yama.ptrace_scope`).

Apps are not yet kept from the person's files: every one runs as the
person. A sandbox for each is the next step on the roadmap.

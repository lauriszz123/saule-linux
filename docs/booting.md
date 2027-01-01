# How it boots

Without a `../saule-wm` checkout, `session/` — a hello-world — is built
as the session instead:

```
$ make APP=session run
...
[init] no data disk: nothing is kept across a reboot
[init] starting session: /bin/session as display

  Hello from Saule on Linux 6.18.64-saule
  uptime  0.82 s
  memory  2051192 kB

[init] session ended
[init] powering off
```

In QEMU with KVM the kernel hands over to init in under a second. The
session then starts at once when there is a [data disk](storage.md), and
after init has waited a second and a half for one when there isn't. The
kernel is 12 MB; the initramfs, with the window manager, the wallpapers and
a graphics driver pack, is 40 MB. The apps stay on the disk until opened.

1. **The kernel** (`config/kernel.config` on top of `allnoconfig`) unpacks the
   initramfs into RAM and runs `/init`.
2. **`/init`** (`init/`, Rust, static musl binary) is PID 1:
   - first moves the system out of rootfs, where the kernel unpacked it,
     into a tmpfs of its own, and starts itself again there
     (`init/src/rootfs.rs`): the kernel never lets `pivot_root` leave
     rootfs, and a sandbox (WebKit's bubblewrap) is made with it;
   - mounts `/proc`, `/sys`, `/dev`, `/dev/pts` (pseudo-terminals, for a
     terminal app), `/run` and `/tmp`;
   - sets the hostname and prints `/etc/motd`;
   - mounts the data disk at `/data`, when there is one: see
     [Storage](storage.md);
   - hands the screen and input devices to the `video` and `input` groups,
     including devices plugged in later;
   - runs `/bin/session` on the console as the **`display`** account (not
     root) with a clean environment (`HOME=/data/home/display` on the
     data disk, `/home/display` in memory without one;
     `XDG_RUNTIME_DIR=/run/user/100`). See [Security](security.md);
   - starts the apps the session asks for, as the person's account and
     not the session's (`init/src/launcher.rs`). See
     [Security](security.md);
   - with more than one console (`console=ttyS0 console=tty1`, as
     `make run-gui` boots), copies what the session and its apps print to
     all of them, so a session that covers the screen with its drawing still
     has its errors on the serial line. Init's own messages go to all of
     them too;
   - reaps orphaned processes;
   - when the session ends, it follows `saule.on_exit`. A crash restarts the
     session after a second; five quick crashes in a row give up.
   - `poweroff`/`reboot` (signals `SIGUSR2`/`SIGTERM`) and Ctrl-Alt-Del shut
     down cleanly.
3. **The session** (`session/`) is an ordinary Saule project. `make` builds
   it with `saule build --shared=/bin/saule` into one file, its bytecode
   and bundled files, which becomes `/bin/session`. The apps and the
   installer are built the same way, and all of them run on one Saule,
   `/bin/saule`, with the native packages it loads for them in
   `/usr/lib/saule/native_packages` (init names that folder to every
   program as `SAULE_HOME`). An app is a few hundred kilobytes so; with a
   runtime and Shine of its own it was twelve megabytes, held in memory
   whether it was open or not. No Saule source is in the image. Bundled
   files unpack to `~/.cache/saule/apps/` on first start.
4. **The apps** are not in the initramfs of a stick or an installed
   system. They are files beside it, in the file system the machine
   started from (`disk/<version>/bin/apps/<name>`, and
   `disk/<version>/bin/` for what only apps run), which init mounts read
   only and links into `/bin` (`init/src/disk.rs`): an app is read from
   the disk when it is opened and takes no memory before. A stick can
   leave (pulled out, or dropped from the USB bus and back as a new
   device): init watches the file system, lets go of it when its device
   has gone, and mounts it in the same place when it is there again.
   Without it there are no apps to open, and the window manager draws no
   Dock; an app that is running stays, read whole when it started.
   `<version>` is the system's own, so an initramfs only ever finds the
   apps built with it. An initramfs started with nothing under it (`make run`,
   `run-netbook`) carries its apps itself, as it did.

## The start screen

From the first framebuffer until the session draws, the screen shows the
sun in white on black with a thin bar under it, as a Mac's. Nobody sees one
program take the screen over from another:

1. **The kernel** draws it (`scripts/patches/linux-*-start-screen.patch`,
   `fb_start_screen.c`), in place of the text console, on whatever
   framebuffer there is: the firmware's at first, then the chip's own
   driver's, in the same place. It fades in from black, the sun first and the
   bar close behind, beside the rest of the start, which never waits for it.
   Only on a quiet start (`quiet`), which every stick and installed system
   is.
2. **Init** says how far the start has come (`init/src/start_screen.rs`,
   through `/sys/module/fb/parameters/start_screen`): init itself, the data
   disk, the apps' disk, the graphics drivers, the session. Each step has a
   stretch of the bar, which goes on slowly while the step's work is done,
   and never back.
3. **The session's** first frame is the same picture, the bar as far as it
   was and, should the session be that quick, faded in as far (`saule-wm/src/ui/StartScreen.sau`, the installer's `StartCover`).
   It says that it draws by making the file `SAULE_STARTED` names. The bar
   fills, and the picture fades away over the login screen, or the desktop
   where there is no password.

The sizes are worked out from the screen's pixels in all three, and have to
stay the same in them: a change to one is a change to each.

Restart, Shut Down and Log Out fade to black, and what is under a session
that has ended is black, not text: the next session fades in out of it.

What the kernel and init print goes to the terminal as ever, unseen.
**Escape** or **V** while the start screen is there shows it, and the start
goes on in text. A debug image's shell is on that terminal.

A session that cannot be started (five quick crashes in a row) is said in
words under a circle with a line across it (`init/src/failure_page.rs`),
which fade in, and out again: Return or the power button restarts the
computer, Escape shows the last lines of the kernel, init and the session,
and after a minute without either it is turned off. Without a keyboard the
page names the power button alone. The whole of it is in
`saule-failure.txt` on the partition SAULE-EFI, readable on any computer.

A kernel that gives up (a panic) starts the computer anew after ten
seconds (`CONFIG_PANIC_TIMEOUT`). Seen at a start: GRUB missed a read of
the stick, which takes one slow moment of it, and started the kernel
without its initramfs; the sun stood there for ever, over the message.

Kernel command line options read by init:

| Option | Default | |
|---|---|---|
| `saule.session=PATH` | `/bin/session` | the executable to run as the session |
| `saule.user=NAME` | `display` | the account it runs as; `root` only when asked for |
| `saule.on_exit=…` | `shell` on a debug image (`make DEBUG=1`), else `poweroff` | `poweroff`, `reboot`, `restart` or `shell` |
| `saule.env.NAME=value` | | adds `NAME=value` to the session's otherwise clean environment, e.g. `saule.env.SHINE_TRACE_FRAMES=1` for its frame times on the console |

And one of the kernel's own: `mitigations=off` turns off the protections
against the faults of processors (Spectre, Meltdown and those found since),
which cost a weak one the most. `/sys/devices/system/cpu/vulnerabilities`
says what is on.

How the session ends is a request init acts on, since the session runs as
`display` and may not power the machine off itself (the window manager's
Shut Down, Restart and Log Out use this):

| Exit code | |
|---|---|
| 0 | the session ended: `saule.on_exit` decides what next |
| 80 | power off |
| 81 | reboot |
| 82 | log out: start a new session at once |
| anything else | a crash: restart it after a second (five quick ones in a row give up) |

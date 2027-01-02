# Sound, the screen, network and sleep

The session runs as an ordinary account, which can't put the machine to
sleep, turn the sound card's volume or bring up a network. `saule-system`
(`system/`, Rust) runs as root beside it for that; init starts it and keeps
it running. It is spoken to through files in `/run/saule/system`:

- a file dropped in `requests/` is one request, a line of text (`sleep`,
  `volume 40`, `mute 1`, `brightness 70`, `wifi join Home<tab>password`,
  `unlock PASSWORD`). Only the session's account can write there;
- `power`, `sound`, `display`, `network`, `login`, `disks`, `clock` and
  `bluetooth` say how each stands, a few lines each,
  rewritten as they change. `cat /run/saule/system/network` shows what
  the window manager's bar is showing.

What it does:

- **Sleep** (`sleep.rs`): suspends to memory (S3 where the machine has
  it, else S0 idle) when asked, when the lid closes, and when the window
  manager says nobody is there or the battery is nearly empty (`sleep
  idle`, `sleep battery`). Left alone, it first looks for something under
  way (`awake.rs`: sound playing, a download, something being installed)
  and says `busy` instead. The screen goes dark and locks before it
  sleeps (`sleep ready`). Drives on USB are the same ones after it, the
  network's address and the time are asked for anew, and NVIDIA's driver
  is told. A sleep the machine refuses is tried three times, one that a
  driver holds up for 10 seconds or more only once, and the reason said
  (`failed`).
  Each sleep is a line in `/data/system/saule-sleep.log`, and in the
  report: how long, why, what woke it, what it took of the battery, what
  kept it awake, and one it never woke from.
  A tablet or a phone does not sleep with its battery nearly empty: the
  window manager shuts it down at 2 percent (`EmptyBattery`), said on the
  screen for 30 seconds before, and the charger calls it off.
  While the screen is off, what is looked at every so often is looked at
  less often (`pace.rs`).
- **Sound**: finds the card's volume and its switch among the mixer's
  controls and turns them, with the kernel's own requests (no ALSA
  library but for playing). The volume chosen is kept on the data disk.
- **The microphone, the headphones and the cards**: the level and the
  switch of what the card records; whether headphones are in their
  socket, where the card says; and, with more than one card that has a
  volume (a USB headset beside the laptop's own), which one plays, told
  to the sound library in `/etc/asound.conf` for programs started after.
  A game controller's own headset socket (a DualShock 4's, a DualSense's)
  is a USB sound card too, and is not switched to when it is plugged in.
- **The computer's sound, recorded**: while the window manager records
  the screen with it (`record-sound 1`), what the programs play is shared
  between the forwarding to the output and the recorder (`saule_heard`,
  `sound.rs`), which `sound` says with `recorded 1`. The sound breaks off
  for a moment as that begins and ends; at any other time nothing of it
  is there. Only the display server's account can listen.
- **What apps were allowed** (`permissions.rs`): an answer for an app and
  what it asked for (`permission set linux.slack<tab>camera<tab>no`),
  kept on the data disk where only root reads it, said in `permissions`,
  and forgotten with the app. Init reads it as an app opens a microphone or
  a camera. See [Security](security.md).
- **Game controllers**: PlayStation (DualShock 3 and 4, DualSense), Xbox,
  Switch and Steam controllers, by USB or Bluetooth, with rumble and
  lights (the kernel's own drivers, `config/kernel.config`). Their input
  devices belong to the `gamepad` group, which the person is in, so games
  read them (`init/src/seat.rs`), and the display server leaves them
  alone: a controller's sticks and motion sensors are not taken for a
  touchscreen, and the pointer stays.
- **Drives that are plugged in** (`disks.rs`): a USB stick's or card's
  partitions are mounted under `/run/media`, by their label, FAT, exFAT,
  NTFS or ext, for the session's account to read and write; `eject sdb1`
  flushes and lets go. The file browser lists them.
- **The desktop** (`desktop.rs`): how much lies in the person's
  `~/Desktop`, which the display server's account cannot look into, and a
  number that goes up as it changes. The kernel says when it does
  (inotify): nothing is asked again at rest. The folder is made where it
  is missing.
- **The clock** (`clock.rs`): once the machine is on a network the time
  is asked of a time server (SNTP), the system's clock is set by it, and
  the PC's own clock with it, in UTC; a note in the settings tells init
  that the PC's clock is no longer in local time. Asked again every six
  hours.
- **Bluetooth** (`bluetooth.rs`): where the machine has a radio, BlueZ's
  daemon is started, with a D-Bus daemon for it that only root may use,
  and asked through `bluetoothctl`: the radio, a search, pairing (a
  keyboard's digits are passed on to be shown), connecting. What was
  paired is kept on the data disk, and so is the radio having been turned
  off, which it then stays when the machine next starts. Turning it on
  lifts the kernel's own block on the radio (rfkill) first, which a
  laptop's firmware remembers. `scripts/fetch-bluetooth.sh` gathers
  BlueZ, D-Bus and Intel's radios' firmware; `BLUETOOTH=0` leaves them
  out. Sound goes to a Bluetooth speaker or headphones through BlueALSA
  (`bluez-alsa-utils`, from the command-line tools). QEMU has no radio; the kernel has one that is a
  program (`/dev/vhci`), which BlueZ's `btvirt` (Ubuntu's
  `bluez-test-tools`) plays when put in an image and started as root
  before `saule-system`: with two of them, one finds, pairs with and
  connects to the other. **No real device has been paired on a real
  radio.**
- **The screen's brightness**: a laptop's backlight
  (`/sys/class/backlight`), the firmware's before the laptop driver's
  before the graphics driver's. Never to nothing: the lowest is the
  dimmest the screen can still be read at.
- **A cable**: an interface with one in it is brought up and asked an
  address for by DHCP (BusyBox's `udhcpc`, so `TOOLS=1`).
- **Wi-Fi**: runs `wpa_supplicant` on the machine's radio and talks to it
  over its control socket: the networks in range, joining one, the ones
  known (kept on the data disk). The radios' firmware files and
  `wpa_supplicant` itself are gathered by `scripts/fetch-wifi.sh`; `WIFI=0`
  leaves them out of the image. The kernel has Intel's radios, Atheros'
  (ath9k), Broadcom's BCM4313 and 43224/5 (brcmsmac) and Broadcom's older
  cards (b43: the HP Mini 210-1000's BCM4312). The older cards' firmware is
  in no repository, Broadcom never having allowed it to be passed on: it
  is cut out of Broadcom's own driver as the image is built
  (`b43-fwcutter`, as distributions' installers do), which makes that
  image one for its builder's machines and not for handing out. `B43=0`
  leaves it out.
  The root is in memory, every file of it: half a minute after the
  start, the firmware of each driver that found no device is deleted
  (`init/src/firmware.rs`). Intel's radios' files alone are 11 MB.

**The keys with pictures on them.** Volume up, down and mute, brightness
up and down, sleep and the power button arrive as keys among the input
devices: from the keyboard itself, from ACPI's video device, or from a
maker's own driver (Dell's and HP's are in the kernel). Shine names them
(`volumeup`, `brightnessdown`, …) and the window manager acts on them and
shows the new level on the screen for a moment.

**Keyboard layouts.** The image carries XKB's descriptions
(`/usr/share/X11/xkb`, from the build machine's xkb-data) and
libxkbcommon to read them; Shine types by the layout chosen. `XKB=` builds
without them, and the system then types as a US keyboard and offers no
other.

The QEMU netbook has a network cable plugged in (`NET=0` takes its card
out), its sound is played through this machine's sound system (PipeWire or
PulseAudio on Linux, WSLg's under WSL, Core Audio on a Mac; `SOUND=0`
throws it away), and `make STICK=stick.img run-netbook` plugs in a USB
stick with that disk image as its contents. QEMU has no radio, no lid, no
battery and no backlight, so Wi-Fi, Bluetooth, the battery and brightness
are seen only on real hardware. It sleeps as a real one does, and wakes by
a key or QEMU's `system_wakeup`, with two faults that are the emulator's:
its virtio graphics card shows nothing any more once it has slept (the
plain card does: `-device VGA` in place of `virtio-vga`), and its chipset
forgets where its power registers were, so that the next sleep returns at
once, and its power button is not heard, until PCI device 00:1f.0 is given
back what it held at 0x40 (`01 06 00 00 80`). With 1 GB of memory its USB 3
controller does not come back either, and no second sleep succeeds; with
3 GB it does.

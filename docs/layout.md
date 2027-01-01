# Layout of this repository

```
Makefile                 the whole build, and the `run` targets
config/
  kernel.config          every kernel option turned on, grouped and explained
  drivers.list           which graphics driver pack each graphics chip needs
init/                    PID 1 (Rust)
  src/main.rs            the boot sequence
  src/mounts.rs          /proc /sys /dev /run /tmp
  src/storage.rs         the data disk: find it, or make it, and mount /data
  src/disk.rs            the apps kept on the disk: mounted, linked into /bin, and mounted again when a stick comes back
  src/installer.rs       started from the stick: the driver pack, unpacked
  src/services.rs        the programs kept running beside the session
  src/launcher.rs        the apps the session asks for, started as the person
  src/system.rs          the machine's name, time zone and clock, as chosen
  src/zone.rs            what a time zone is right now
  src/console.rs         the real terminal behind /dev/console (for Ctrl-C)
  src/session.rs         start the session, restart it, reap orphans
  src/output.rs          what the session prints, copied to every console
  src/account.rs         accounts from /etc/passwd, dropping root for the session
  src/person.rs          the person's account, named after them, and its home
  src/seat.rs            screen, input and sound devices to their groups, hotplug included
  src/standing.rs        each program's share of processor and disk, who is ended first when memory runs out; each disk's request order
  src/software.rs        the command-line tools on the data disk, laid over /usr; the system's own files they bring their own of, deleted from memory
  src/swap.rs            swap: compressed in memory, and a file on the data disk
  src/firmware.rs        firmware for chips the machine lacks, deleted from memory once the drivers have found theirs
  src/power.rs           poweroff / reboot and the signals for them
  src/cmdline.rs         saule.* kernel options
  src/log.rs             init's own messages
install/                 saule-install (Rust): lays out a disk, puts GRUB on
                         it, installs; also makes the stick's image
  src/layout.rs          where things are on a disk
  src/grub.rs            GRUB's two files, written where the BIOS looks
  src/disks.rs           the machine's disks, and what is on each
  src/drivers.rs         which driver pack a graphics chip needs
  src/target.rs          installing onto this machine's disk
  src/update.rs          an update file: made, checked, applied
  src/cpio.rs            the archive the apps travel in, inside an update
  src/answers.rs         what the installer was told, put on the data disk
  src/image.rs           a stick's image, made on the build machine
password/                how a password is kept (Rust): made by
                         saule-install, checked by saule-system
pkg/                     pkg (Rust): Ubuntu's packages, fetched, checked
                         and installed on the data disk
sudo/                    sudo (Rust): a command as root, after the
                         person's password
commands/                wmctl and the Mac's commands around it (open,
                         pbcopy, pbpaste, screencapture, say, caffeinate,
                         diskutil)
wayland/                 saule-wayland (Rust): Linux apps' windows as
                         Saule windows (see "Linux apps")
web/                     webengine (Rust, a native package): the web
                         engine for the Web app (see "Web")
  src/engine.c           the engine library: WPE WebKit's platform
                         "saule", in the saule-webkit package
  src/video.c            GStreamer made ready for its video, on a
                         thread of its own (tests/video_test.c,
                         `scripts/build-wpe.sh test`)
  src/memory.c           how much memory a page has before it gives
                         some back, and before it is ended
                         (tests/memory_test.c)
pdf/                     saule-pdf (Rust): a page of a PDF as a picture,
                         for Preview (hayro draws it)
system/                  saule-system (Rust): what the session asks the
                         machine for
  src/tasks.rs           saule-tasks, a program of its own beside it:
                         what is running and how busy the machine is,
                         for Task Manager
  src/requests.rs        requests, as files dropped in a folder
  src/power.rs           the battery's status, the lid, the speed
  src/sleep.rs           sleep: every way in, and what follows it
  src/sleeplog.rs        each sleep, kept for the report
  src/awake.rs           what it is not put to sleep for
  src/pace.rs            slower while the screen is off
  src/sound.rs           the volume, through the card's control device
  src/backlight.rs       the screen's brightness
  src/disks.rs           drives plugged in: mounted, and let go of
  src/clock.rs           the time, from a time server
  src/bluetooth.rs       BlueZ, started and asked
  src/update.rs          an update file installed when asked
  src/login.rs           the person's name; checking and changing the
                         password
  src/network.rs         a cable's interface, and how every one stands
  src/wifi.rs            wpa_supplicant, started and talked to
  dhcp                   what udhcpc runs when it is given an address
installer/               the installer's window, a Saule project (uikit)
  src/model/             the disks, the installation under way, the tool
  src/pages/             one view per step: welcome, keyboard, account,
                         disk, confirm, installing, done
  dev/fake-install       stands in for saule-install on a desktop
session/                 the fallback session: a hello-world Saule project,
                         built when there is no ../saule-wm
examples/                small sessions and apps for trying one thing
  bench/                 a fixed amount of work, timed: calibrates SLOW=
  compositor-demo/       a test display server for Shine's compositor
  shine-demo/            a smoke test for Shine on the bare screen
  gpu-load/              an app that draws a steady load, to see where
                         drawing runs (CPU or GPU)
  pty-check/             a shell behind a pseudo-terminal, as a terminal
                         app runs one
rootfs/                  copied into the image as is
  etc/                   hostname, motd, passwd, group, profile
scripts/
  mkinitramfs.sh         assemble the tree (+ shared libraries) and pack it
  mkoverlay.sh           pack what is unpacked over it at boot: a driver
                         pack, the installer
  stage.sh               what those two share
  check-libraries.sh     whether every program in the tree finds its
                         libraries there: run on each image as it is made
  fetch-wifi.sh          wpa_supplicant and the radios' firmware, gathered
  fetch-debs.sh          a package and what it needs that the build machine
                         lacks, unpacked, never installed: what the fetch
                         scripts and mkgrub.sh take from apt
  fetch-graphics-firmware.sh  what Intel's graphics chips load (their
                         display's power states), gathered
  mkgrub.sh              GRUB for a BIOS and for UEFI, as the files a disk
                         boots with
  patches/               changes made to Mesa, each saying why
  check-config.sh        catch kernel options that were silently dropped
  build-drivers.sh       build the graphics driver packs (Mesa, libdrm)
  build-wpe.sh           build WPE WebKit and the engine library, and
                         pack them as saule-webkit
  webkit-depends.py      the Ubuntu packages saule-webkit's libraries need
  qemu-netbook.sh        QEMU dressed as the HP Mini 210-1001sa
  docker.sh              the build in a container, for a Mac
docker/Dockerfile        that container
build/                   downloads, kernel source and output (not in git)
disks/                   the emulated netbook's hard disk (not in git, and
                         not removed by `make clean` or `make distclean`)
```

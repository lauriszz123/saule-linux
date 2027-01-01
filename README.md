# Saule Linux

A small Linux distribution that starts straight into a desktop written in
[Saule](https://github.com/lauriszz123/saule).

There's no systemd and no X11 or Wayland desktop underneath: a Linux
kernel, a small init written in Rust, and the **session**, a display
server and window manager written in Saule
([saule-wm](https://github.com/lauriszz123/saule-wm)). The system runs
from memory; its apps stay on the disk until they are opened. It updates
itself over the internet, runs Flathub and Ubuntu apps beside its own, and
draws on Intel, AMD and NVIDIA graphics chips.

## The repositories

Saule Linux is built from three repositories, checked out side by side,
and the Saule language beside them:

| Repository | What it is |
|---|---|
| **saule-linux** (this one) | the system: the kernel's configuration, init, the system service, the installer and updates, pkg, sudo, the Linux app bridge, the web engine, and the `make` that builds it all |
| [saule-wm](https://github.com/lauriszz123/saule-wm) | the session: the display server and window manager, a Mac's desktop on a computer and an iPad's on a tablet |
| [saule-linux-apps](https://github.com/lauriszz123/saule-linux-apps) | the apps it ships with: Settings, Files, Terminal, Web, the App Store and the rest |
| [saule](https://github.com/lauriszz123/saule) | the language; its SDK is what the native packages here build against |

## Quick start

```sh
curl -fsSL https://lauriszz123.github.io/saule/install.sh | sh
for r in saule saule-linux saule-wm saule-linux-apps; do
  git clone https://github.com/lauriszz123/$r.git
done
(cd saule-wm && saule install)
cd saule-linux && make && make run-gui
```

`make usb-image` makes `build/saule-linux.img`, a USB stick to install
from. The host packages, Web's native package and every `make` command are
in [Building and running](docs/building.md).

## What to read

| To learn about | Read |
|---|---|
| Building, running in QEMU, every `make` command | [docs/building.md](docs/building.md) |
| How the machine starts: kernel, init, the session | [docs/booting.md](docs/booting.md) |
| Installing from a USB stick, and the disk's layout | [docs/installing.md](docs/installing.md) |
| Graphics drivers: Intel, AMD and NVIDIA | [docs/graphics.md](docs/graphics.md) |
| Several displays | [docs/displays.md](docs/displays.md) |
| Updates: from a file and over the internet | [docs/updating.md](docs/updating.md) |
| Publishing an update | [docs/releasing.md](docs/releasing.md) |
| Logging in and accounts | [docs/logging-in.md](docs/logging-in.md) |
| Sound, the screen, Wi-Fi, Bluetooth, sleep, game controllers | [docs/system-service.md](docs/system-service.md) |
| The data disk and what is kept | [docs/storage.md](docs/storage.md) |
| Web, the browser, and its extensions | [docs/web.md](docs/web.md) |
| Linux apps: Wayland, X11, Flathub, the App Store | [docs/linux-apps.md](docs/linux-apps.md) |
| Security | [docs/security.md](docs/security.md) |
| When something goes wrong: the boot menu and reports | [docs/troubleshooting.md](docs/troubleshooting.md) |
| Reports sent over the internet | [docs/reports.md](docs/reports.md) |
| Where each part of this repository is | [docs/layout.md](docs/layout.md) |
| What the interface follows | [docs/UI-SPEC.md](docs/UI-SPEC.md) |
| What comes next | [ROADMAP.md](ROADMAP.md) |

## The two layers

The Rust layer is what a Saule program can't be: init, the kernel's
configuration, `saule-install`, native Saule packages and `saule build`.
Everything a person sees is the Saule layer: the session, the display
server and window manager, the apps, and the installer's window.

## Contributing

Bug reports, ideas and pull requests are welcome, here and in
saule-wm and saule-linux-apps: see [CONTRIBUTING.md](CONTRIBUTING.md).
Every commit is signed off (`git commit -s`).

## License

Saule Linux is free software under the GNU General Public License,
version 3 only ([LICENSE](LICENSE)), and so are saule-wm and
saule-linux-apps: it may be used, changed and shared, and whatever is
made from it and handed on is under the same license, with its source.
Copyright © 2026 lauriszz123 and the contributors.

The kernel's configuration and patches (`config/kernel.config`,
`scripts/patches/`) are part of Linux and under its license, GPL-2.0.
What a system installs (Ubuntu's packages, WPE WebKit) keeps its own.

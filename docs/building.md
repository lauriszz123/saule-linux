# Building and running

`make` here builds `../saule-wm` as the session and every app in
`../saule-linux-apps` into the image; the apps reach the window manager
through `../saule-wm/api`. The libraries they are written with,
[saule-uikit](https://github.com/lauriszz123/saule-uikit) (views) and
[saule-shine](https://github.com/lauriszz123/saule-shine) (windows,
drawing, input and sound, a native package), come from GitHub with
`saule install`.

```sh
curl -fsSL https://lauriszz123.github.io/saule/install.sh | sh
for r in saule saule-linux saule-wm saule-linux-apps; do
  git clone https://github.com/lauriszz123/$r.git
done
(cd saule-wm && saule install)
# Web's native package: built here, installed beside Shine
(cd saule-linux/web && cargo build --release &&
  cp target/release/libsaule_webengine.so ~/.saule/native_packages/)
cd saule-linux && make && make run-gui
```

## Host packages and commands

Host packages (Ubuntu):

```sh
sudo apt install build-essential flex bison bc libelf-dev libssl-dev cpio zstd kmod \
                 qemu-system-x86 busybox-static
rustup target add x86_64-unknown-linux-musl
sudo usermod -aG kvm $USER     # optional: KVM makes QEMU fast (log in again)
```

Then:

| Command | What it does |
|---|---|
| `make` | download and build the kernel, build init and the session (`../saule-wm`, else `session/`), pack the initramfs |
| `make run` | boot in QEMU on this terminal (`Ctrl-A X` quits QEMU) |
| `make run-gui` | boot in a QEMU window: the screen the display server will draw on. On a Mac the window captures every shortcut, Cmd+Space included; `QEMU_DISPLAY=…` sets another `-display` |
| `make run-vnc` | the same, served over VNC on 127.0.0.1:5901 (password `saule`, `VNC_PASSWORD=…` to change it) for a viewer that scales it to its window; on a Mac it opens Screen Sharing, where the launcher is Cmd+D |
| `make run-netbook` | boot in QEMU dressed as the HP Mini 210-1001sa (N450, 1 GB, SeaBIOS, 1024×600, a 250 GB SATA hard disk, USB 2.0, PS/2, a USB tablet as the pointer), with KVM when available: `scripts/qemu-netbook.sh`. The disk is `disks/netbook.qcow2`, made empty on the first run and kept: see [Storage](storage.md). On a Mac, in QEMU's own window at the netbook's size, one netbook pixel to a point (QEMU runs from a non-Retina copy of itself, `build/qemu-netbook.app`) |
| `make SLOW=1 run-netbook` | the same at about the netbook's speed: KVM capped at 8% of one core (an estimate; `SLOW=12` sets another percentage). Calibrate with `examples/bench` |
| `make GL=0 run-netbook` | the same with no 3D in its virtual GPU, so the system draws on its processor. Otherwise the GPU has 3D wherever this machine's QEMU can do it, and the window manager draws on this machine's GPU: on Linux and under WSL with QEMU's OpenGL modules (`qemu-system-modules-opengl` on Debian and Ubuntu); not with Homebrew's QEMU on a Mac, which is built without OpenGL. The script says which it is as it starts. Needs the `virtual` driver pack: `make drivers` builds it once (meson, ninja, python3-mako and python3-yaml on the host; on a Mac the build container has them) |
| `make MEMORY=2G run-netbook` | the netbook with its memory upgraded |
| `make run-vesa` | the netbook with no graphics driver: the screen the BIOS set up, as a chip with no driver would show |
| `make DEBUG=1 run` | add BusyBox at `/bin`: a shell when the session ends |
| `make APP=examples/compositor-demo APPS="examples/shine-demo" run-netbook` | a session plus apps, each built into `/bin/apps/<name>`, named after its `saule.config` `name:`. Without `APPS=`, every app in [`../saule-linux-apps`](https://github.com/lauriszz123/saule-linux-apps), the ones that ship; none starts by itself, the launcher opens them |
| `make TOOLS=0 …` | leave out the command-line tools (BusyBox in `/usr/bin`, there by default for a terminal app's shell) |
| `make APPEND="saule.on_exit=restart" run` | pass kernel command line options |
| `make apps` | build only the apps, into `build/apps`: what the window manager opens when it runs nested on a desktop |
| `make usb-image` | `build/saule-linux.img`, a USB stick as a file: see [Installing](installing.md). On a Mac it is made in the container and copied to `out/saule-linux.img` |
| `make usb DEVICE=/dev/sdX` | write that image to a stick (as root; the stick is erased). Not on a Mac, where it says how: balenaEtcher, or `dd` to the stick's `/dev/rdiskN` |
| `make run-usb` | the QEMU netbook started from the stick, into the installer. `DISK=file.qcow2` gives it a disk to practise on instead of `disks/netbook.qcow2` |
| `make run-disk` | the QEMU netbook started from its hard disk alone: what the installer put there |
| `make update` | a signed update file for systems already installed (see [Updating](updating.md)) |
| `make test` | run the tests of init, the installer tool, the system service and the password crate |
| `make menuconfig` | change kernel options; copy the keepers into `config/kernel.config` |
| `make check-config` | list options `config/kernel.config` asked for but didn't get |
| `make clean` / `make distclean` | remove build output / everything including the kernel source. Neither touches `disks/` |

`SAULE=/path/to/saule` (a Saule with `saule build`), `APP=/path/to/project`
(the session), `WM=/path/to/saule-wm`, `BUSYBOX=…` and `QEMU=…` override what
gets used.

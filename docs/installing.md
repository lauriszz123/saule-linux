# Installing

`make usb-image` builds `build/saule-linux.img`: a USB stick, as one file.
Write it to a stick (`make usb DEVICE=/dev/sdX` as root; from Windows, Rufus
in its DD mode or balenaEtcher), and a PC starts from it: by its BIOS, as
the netbook does, or by UEFI where there is no BIOS, which is most PCs made
since about 2012. With UEFI, **Secure Boot has to be off** in the
firmware's settings: nobody has signed this GRUB.

The stick starts the **installer** (`installer/`, a Saule program):

1. **Welcome**: install, or *Try It First*, which starts Saule Linux as it
   runs from the stick and touches no disk.
2. **Choose the keyboard**: its layout, from every one XKB describes, with
   a search and a field to try the keys in. Asked first, because the next
   page has a password typed on it.
3. **Who is this computer for?**: a name, the short name the account
   goes by (made from the name as it is typed, and there to be changed),
   and a password to ask for when the computer starts. The password can
   be left out.
4. **Choose a disk**: every disk but the stick (SATA, NVMe, eMMC, USB),
   with its size and what is on it: empty, Windows, another Linux, both,
   Saule Linux. A system that no longer starts is still told for what it
   was: its partitions say whose they are after their file systems are
   gone, and a GPT damaged at the start of the disk is read from its copy
   at the end.
5. **Confirm**: said to fit the disk. An empty one is simply installed on.
   One with Windows on it says so, and asks to erase with a button Enter
   can't press. One with Saule Linux already offers to keep its files:
   the system is written again and `/data` is left alone.
6. **Installing**, then **Restart**, with the stick taken out first.

The answers go to `saule-install` in a file it removes as it reads it, and
from there onto the new data disk: the layout as `/data/system/keyboard`,
the name and the password in `/data/account` (see
[Logging in](logging-in.md)). Installing again with the files kept replaces
only what was answered this time.

What it installs:

```
sector 0          GRUB's first stage, and the partition table (MBR)
sectors 1–2047    GRUB itself, for a BIOS
partition 1       SAULE-BOOT, ext2, 512 MB: the kernel, the initramfs, one
                  graphics driver pack, GRUB's configuration, and the
                  apps (disk/<version>/)
partition 2       SAULE, ext4: /data, the rest of the disk
partition 3       GRUB for UEFI: FAT32, the last 34 MB
```

One disk starts either kind of machine, so a disk moved from an old PC to
a new one still starts.

The system still runs from memory once installed: GRUB loads the kernel and
the initramfs from the first partition. All that is read from it after
that is the apps, for which init mounts it read only; nothing writes to it
but an [update](updating.md), so no power cut and no program can leave a
machine that doesn't start. The second partition is the
[data disk](storage.md).

Until it is given a name, a machine is called after what it is, as its
maker's firmware says: an Inspiron 7559 is `Inspiron-7559`
(`init/src/system.rs`), and that is the name the first start offers.

**After installing**, the first start is already typed in the layout
chosen, and asks three things, over the desktop
they are about to change (the window manager's first-start setup): a name
for the computer, the time zone, and the look. Each takes effect as it is
chosen, and is kept on the data disk: `/data/system/hostname` and
`timezone`, which init acts on as they change (`init/src/system.rs`). A PC
that had Windows on it keeps local time in its own clock where Linux
expects UTC; the installer notes that (`/data/system/clock`), and the time
comes out right once a zone is chosen.

The writing is done by `saule-install` (`install/`, Rust), which the
installer runs and watches: `saule-install disks` lists what it shows, and
`saule-install install sda` does the rest. The same program makes the
stick's image on the build machine, so both disks are laid out by one piece
of code. GRUB's two files are built by `scripts/mkgrub.sh`.

In QEMU: `make run-usb` starts the netbook from a stick, and what it
installs on is the netbook's disk, `disks/netbook.qcow2` — or
`DISK=build/practice.qcow2`, made empty the first time. QEMU can't take
the stick out, so after installing, shut down and `make run-disk`. Both
take `EFI=1`: the same machine with UEFI firmware (OVMF) and no BIOS. To see
the installer's pages on a desktop without installing anything:
`cd installer && SAULE_INSTALL=dev/fake-install saule run .`

A stick's kernel options are `BOOT_OPTIONS` (default `quiet`), which the
installed system inherits.

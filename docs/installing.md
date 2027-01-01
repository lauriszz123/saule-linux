# Installing

`make usb-image` builds `build/saule-linux.img`: a USB stick, as one file.
Write it to a stick (`make usb DEVICE=/dev/sdX` as root; from Windows, Rufus
in its DD mode or balenaEtcher), and a PC starts from it: by its BIOS, as
the netbook does, or by UEFI where there is no BIOS, which is most PCs made
since about 2012. With UEFI, **Secure Boot has to be off** in the
firmware's settings: nobody has signed this GRUB.

The stick starts the **installer** (`installer/`, a Saule program). A page
with nothing to ask is passed over: on a computer with one empty disk and a
cable it asks for the region, the keyboard and the account, and installs:

1. **Welcome**: install; *Try It First*, which starts Saule Linux as it
   runs from the stick and touches no disk; or, where a disk has a Saule
   Linux already, *Repair*.
2. **Country or region**: the time zone and the keyboard's layout follow
   from it (`installer/src/model/Regions.sau`, from the lists of the time
   zone database). A country with several time zones is asked which. The
   first start then doesn't ask for the zone.
3. **Keyboard**: the region's layout chosen, every one XKB describes to
   choose from, and a field to try the keys in. Before the password is
   typed. A tablet with no keyboard keeps the region's and isn't asked.
4. **Wi-Fi**: only without a cable and with a radio, and can be left out.
   The network is kept for the installed system.
5. **Account**: a name, the short name the account goes by (made from the
   name as it is typed, from Cyrillic and Greek letters as well), and a
   password, which can be left out.
6. **Disk**: every disk but the stick (SATA, NVMe, eMMC, USB), with its
   size and what is on it: empty, Windows, another Linux by its name, both,
   Saule Linux. A system that no longer starts is still told for what it
   was: its partitions say whose they are after their file systems are
   gone, and a GPT damaged at the start of the disk is read from its copy
   at the end. A disk under 4 GB is shown and can't be chosen. Passed over
   where only one disk would do.
7. **Beside another system**, on a disk that has one: beside it, or the
   whole disk erased; then how much each gets ([below](#beside-another-system)).
8. **Confirm**: said to fit the disk. An empty one is simply installed on.
   What erases asks with a button Enter can't press. A disk with Saule
   Linux offers to keep its files: the system is written again and `/data`
   is left alone. On a battery under 10 % and no charger nothing is begun.
9. **Installing**, then **Restart**, with the stick taken out first.

With a network, the latest version takes the stick's place as the last
step (`install/src/newest.rs`): the stick's is on the disk and starts
already, then the release is downloaded, checked as an
[update](updating.md) is, and put over it, with the graphics files of the
computer's chips. Without a network, with a server that doesn't answer, or
with *Skip Download*, the stick's version stays and nothing more is said.

The answers go to `saule-install` in a file it removes as it reads it, and
from there onto the new data disk: the layout as `/data/system/keyboard`,
the zone as `/data/system/timezone`, the country as `/data/system/region`
(how [Linux apps](linux-apps.md) write dates and numbers), the name and the password in
`/data/account` (see [Logging in](logging-in.md)). Installing again with
the files kept replaces only what was answered this time.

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
chosen, and asks two things, over the desktop they are about to change
(the window manager's first-start setup): a name for the computer and the
look; the time zone as well on a system installed without one. Each takes
effect as it is chosen, and is kept on the data disk:
`/data/system/session/hostname` and `timezone`, which init acts on as they
change (`init/src/system.rs`). A PC that had Windows on it keeps local time
in its own clock where Linux expects UTC; the installer notes that
(`/data/system/clock`), and the time comes out right once a zone is known.
Beside a Windows that stays, the clock is kept in local time for good
(`shared` in that file), or the two would each put the other's time wrong.

## Beside another system

Windows and Linux, on an MBR disk started by the BIOS or a GPT disk
started by UEFI (`install/src/beside.rs`). The disk has to be started the
way this computer was: a stick started the other way says so.

Room is found in this order: 40 GB of free space or more is taken as it
is; else the largest partition that can give some is made smaller, by as
much as the slider says, with at least 6 GB left free in it and at least
8 GB for Saule Linux. NTFS is made smaller by `ntfsresize`, ext4 by
`resize2fs`; neither writes to the disk itself. Other file systems are
left alone. It is refused, with what to do about it, when Windows is
hibernated or was shut down with Fast Startup, when its disk is marked to
be checked or has errors, with BitLocker or LUKS, when a Linux was not
shut down, and when the partition is too full.

**No power cut may lose a file of the other system**, whenever it comes:

1. The tool that makes the file system smaller works on a file that stands
   in for the partition (`fuse.rs`, `held.rs`). What it writes where
   nothing was goes to the disk at once: the copies of what has to move.
   What it writes over anything in use is held in memory. Up to its end
   the other system is as it was.
2. What was held is put in place at once. For ext4 as a transaction in the
   file system's own journal (`shrink/ext4.rs`), which any Linux finishes
   when it mounts it. For NTFS all of it is first written to free space
   past the new end (`shrink/redo.rs`), which the next start of the stick
   finishes; and in an order in which every file can be read at every
   point, with the mark first that has Windows check its disk.
3. The partition table: on a GPT the copy at the end first, then the one
   at the start, each with its sums; on an MBR one sector
   (`table.rs`). The other system's partition gets shorter in the same
   write that makes Saule Linux's two.
4. Saule Linux's own partitions are written. Nothing starts from them yet.
5. What starts the computer comes last. On an MBR, GRUB goes in the
   megabyte before `SAULE-BOOT`, and the first sector's code (not its
   table) leads to it; what was there is kept (`grub/other.mbr`). With
   UEFI, GRUB goes in a folder of its own in the EFI partition there is
   (`EFI/saule`), with an entry in the firmware's list, first; the other
   systems' files and entries are not touched.

The computer then starts with a menu, Saule Linux first and chosen after
five seconds, with an entry for each other system (`grub/others.cfg`).
Updates leave those entries as they are. Installing Saule Linux again uses
its own room again, and *Remove Saule Linux* (under *Repair*) gives the
start back and takes its partitions out; the free space is the other
system's to take, in its own disk tool.

Firmware that only ever starts Windows' own loader, whatever its list says
(some Acer and Dell machines), has to be told in its boot menu.

## Repair

*Repair* on the first page (`install/src/repair.rs`), for a Saule Linux
found on a disk. None of it touches the files on it:

- **Repair startup**: both file systems are checked and mended; an update
  that never showed a screen is taken back to the version before it, which
  an update keeps in `SAULE-BOOT` (`previous/`) until the new one has
  started; damaged system files are replaced from the stick; GRUB and the
  firmware's entry are written again.
- **Reset the password**: only what checks the password is replaced. The
  disk is not encrypted, so whoever can start the computer from a stick can
  do this, here in a minute and by hand before. What keeps them out is a
  password in the firmware's settings, with other disks than the
  computer's own not started from.
- **Reinstall Saule Linux**, with files and settings kept.
- **Remove Saule Linux**, where another system is on the disk.

## How it is made

The writing is done by `saule-install` (`install/`, Rust), which the
installer runs and watches: `saule-install disks` lists what it shows, and
`saule-install install sda` does the rest (`room`, `about`, `repair`,
`password` and `remove` are the others). The same program makes the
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

`FAKE_DISKS` (`one`, `windows`, `beside`, `saule`, `none`, `small`) says
which computer that is; `installer/tests` walks through the pages with it,
and checks each on every size of screen.
`scripts/test-shrink.sh` makes disks with NTFS and ext4 on them smaller
and cuts the power at every stage, as a user with a FUSE of its own; the
other tests of `install/` need no file system. The NTFS tools come from
Ubuntu (`scripts/fetch-ntfs.sh`), into the installer's archive alone.

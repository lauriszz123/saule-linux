# Storage

The system runs from memory: the initramfs is all of it but the apps,
which are read from where it started, and what it writes there is gone at
power-off. What should last goes on the **data disk**,
which init (`init/src/storage.rs`) mounts at `/data`:

- an ext2/3/4 file system labelled `SAULE`, on any disk or partition, is
  the data disk: the [installer](installing.md) makes one, and
  `mke2fs -L SAULE /dev/sdX1` makes one by hand;
- failing that, an internal disk that is **completely empty** — nothing in
  its first megabyte — gets one partition with such a file system: ext4,
  journaled;
- a disk with anything on it is never touched, and neither is one on a USB
  port. The netbook's disk may still hold Windows. Started from the stick,
  no disk is touched at all until the installer is told to.

With a data disk the session's home is `/data/home/display`, and it gets
`SAULE_DATA=/data`. The window manager keeps its settings in
`~/.config/saule/wm.conf`, so they survive a restart; Settings → Storage
shows the disks and what is on them. The person's home is beside it,
`/data/home/ada`: where their files are, and where apps start. The
session's group may pass through it and write in its `Pictures`, where the
window manager puts a picture of the screen; nothing else of it is the
session's. Without a data disk everything works as before and nothing is
kept.

A machine can lose power at any moment, so the disk is treated that way:

- it is ext4, with a journal committed every two seconds: a power cut
  loses at most the last two seconds of writes, never the file system.
  Not synchronous, as it once was: it holds the command-line tools and
  what is built and fetched with them, thousands of small files, which
  written one at a time took minutes. A disk without a journal (ext2)
  is still mounted synchronously;
- it is checked with `e2fsck` before it is mounted, and mended if need be;
- caches stay in memory (`XDG_CACHE_HOME=/home/display/.cache`). A cache
  is rebuilt when it is missing, but a damaged one on the disk would be
  trusted on every boot: a built Saule app unpacks its libraries into
  one, and a session that can't load them never starts;
- it is unmounted before power-off and reboot.

`mke2fs` and `e2fsck` are the build machine's own (e2fsprogs), copied into
the image with their libraries. An image built without them formats with
BusyBox's `mke2fs` instead (`TOOLS=1`): ext2, no journal, no check.

`make run-netbook` has the netbook's disk: `disks/netbook.qcow2`, 250 GB
as the guest sees it, as large as what was written to it on this machine.
Delete the file to start again with an empty disk;
`scripts/qemu-netbook.sh --no-disk` boots without one, `--disk FILE` with
another. `make run` and `make run-gui` have no disk.

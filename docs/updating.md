# Updating

An installed system is updated from a file, `saule-linux-<version>.update`:
the kernel, the initramfs, the apps and the driver packs, as the stick
carries them, with a signature at its end. `make update` makes one (after `make
update-key`, once, has made the key it is signed with: the private half in
`keys/`, which is not in the repository and wants keeping safe, and the
public half in `config/update.pub`, which is built into `saule-install`).

Put on a USB drive, or in Downloads, the file is found by Settings
(General, Software Update), which shows the version running and the one
offered. Installing it asks `saule-system`, which runs `saule-install
update`: the file is checked against the key before anything is written,
the new files are written beside the old ones in the system's partition
and flushed, and then renamed over them, so a power cut leaves the old
system or the new. The computer starts the new one the next time it
starts. What is kept on the data disk is not touched, and the kernel
options the machine starts with stay as they are.

The apps travel in front of the initramfs, in the same file of the update,
as an archive of their own (`install/src/cpio.rs`). The updater unpacks
them into `disk/<version>/` before it replaces the initramfs, and leaves
the running version's there until the update after, so each initramfs
finds its own apps whenever the power goes. A system installed before the
apps were kept on the disk has an updater that knows nothing of this: it
writes the file whole, the kernel unpacks both archives into memory, and
that system starts with its apps where it always had them. It keeps them
on the disk from its next update on.

An update also carries the packages of the system's own that Ubuntu's
archive does not have (the web engine, `saule-webkit`, when
`build/webkit/` has it): they are written to the data disk, not the
system's partition, and saule-system installs them in the background.

**Over the internet**, updates are the releases of this repository on
GitHub (`make release NOTES=file`, `scripts/release.sh`): a tag per
version, holding the update file, the graphics files of each NVIDIA and
AMD branch, and `release.txt`, which names the version, the file, its size
and SHA-256, and the release notes. saule-system looks at the newest a
minute after the system starts, every six hours after, and when Check for
Updates is pressed (`system/src/update.rs`). A newer version is shown in
Settings with its notes, downloaded when asked, checked against the
SHA-256 as it comes, and installed as one from a drive is, its signature
checked. The graphics files a machine's chips take come with it.

**The system's partition is kept tidy.** It is 512 MB and holds two
versions' apps at most: the one running and the one that starts next.
At every start saule-system runs `saule-install tidy`, which takes away
what a write cut short left behind (`….new`), any older version, and the
graphics files downloaded for versions no longer there. An update makes
the same room before it writes, so an interrupted update never leaves
less room for the next (saule-linux#120).

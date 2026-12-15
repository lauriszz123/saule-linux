# Releasing an update over the internet

Saule Linux updates itself the way an iPhone or a Mac does. Each new
version is a GitHub release of this repository. The machines find it by
themselves and show it in Settings → General → Software Update, with
what is new in it. Tapping **Update Now** downloads it, checks it and
installs it, and **Restart Now** starts the new system. Nothing kept is
touched, documents and settings included.

## What a release is

- **Tag:** `v` and the update's version, e.g. `v2026.12.15.0130`. The
  version comes from the initramfs (`/etc/saule-release`), so it is
  never typed by hand.
- **`saule-linux-VERSION.update`:** the signed update file, the same one
  a USB drive carries (`make update`).
- **`saule-linux-VERSION-NAME.graphics`:** the drivers of a graphics
  chip maker, one file each (`amd`: Radeon firmware; `nvidia-580`,
  `nvidia-620`: NVIDIA's own driver, by branch), signed the same way.
  The update leaves them out: a machine downloads only those its chips
  use (below). A USB drive carries all of them.
- **`release.txt`:** what the machines read. GitHub serves the latest
  release's copy at a fixed address:
  `https://github.com/lauriszz123/saule-linux/releases/latest/download/release.txt`

  ```
  SAULE-RELEASE 1
  version 2026.12.15.0130
  file saule-linux-2026.12.15.0130.update
  size 151439804
  sha256 41dd7c…
  graphics amd saule-linux-2026.12.15.0130-amd.graphics 45871104 9c04e1…
  graphics nvidia-580 saule-linux-2026.12.15.0130-nvidia-580.graphics 113246208 77a0b2…
  notes
  # Saule Linux 2026.12.15.0130

  ## New
  - …
  ```

- **The release's description:** the same notes, for the web page.

## What the machine does

All of it is in `system/src/update.rs`, which runs as root in
saule-system:

1. **When it looks.** One minute after it starts, every six hours after
   that, and on **Check for Updates**, it reads `release.txt` with
   `pkg get` over HTTPS, with the certificate checked.
2. **What it offers.** A version newer than the one running
   (`/etc/saule-release`) is offered: the `update` status says `online
   available`, with `latest` and `size`, and `update-notes` holds the
   notes.
3. **Update Now.** It runs `pkg download` into
   `/data/system/var/cache/update/`, saying `progress DONE TOTAL` as the
   file arrives. A file whose SHA-256 differs from the note's is thrown
   away.
4. **Installing.** It runs `saule-install update`, which checks the
   Ed25519 signature against the key built into the system. An update
   that is unsigned, signed by another key or older than the one running
   is refused. It then writes the new system beside the old one.
5. **Graphics files.** Once the update is written, `saule-install
   graphics-wanted VERSION` names the graphics files the new version
   needs on this machine: those of its chips, from what init found as
   it started (`/run/saule/graphics`). NVIDIA's are wanted only where
   NVIDIA's driver is the one used (chosen in Settings → Displays, or
   by Automatic). Each is downloaded and checked as the update is, then
   `saule-install graphics FILE` checks its signature and unpacks it
   beside the new version (`disk/VERSION/graphics/NAME/`). A machine
   that started without files it uses (a missed download, or NVIDIA's
   driver just chosen) fetches them in the background
   (`system/src/graphics.rs`).
6. **Restart Now** starts the new system.

A machine without internet, or without a data disk, still takes update
files from a USB drive or Downloads, as before.

## Publishing one

1. Commit and push the fixes in every repository, each with its issue.
2. Build the update, as for a USB drive:
   ```
   make update SAULE=/home/lrc/saule/target/release/saule
   ```
3. Write the notes: what changed, in the System Settings tone, short and
   neutral. Name what is new and what is fixed, not how. For example:
   ```
   ## New
   - Software Update finds and installs new versions over the internet.

   ## Fixed
   - Glass in Weather blurs what is behind it again.
   ```
4. Publish:
   ```
   make release NOTES=path/to/notes.md
   ```
   The script tags `vVERSION`, uploads the update file and
   `release.txt`, and makes it the latest release. It refuses a version
   already released.
5. Check it on a machine: Settings → General → Software Update →
   **Check for Updates** shows the new version and its notes.

## Notes

- `SAULE_UPDATE_FEED` set in saule-system's environment points it at
  another `release.txt`, for trying a release out before publishing it.
- A release can be withdrawn with `gh release delete vVERSION`. The
  previous release becomes the latest again, and machines that have not
  yet downloaded the withdrawn one stop offering it at their next look.
- The signing key is `keys/`, and it is never committed. Without it no
  update can be made.

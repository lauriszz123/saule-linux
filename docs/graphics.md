# Graphics drivers

**One driver pack per machine.** The stick carries every graphics driver
pack that was built (`make drivers DRIVERS=gen3`), each as an archive the
kernel unpacks over the initramfs. The installer looks at the machine's
graphics chip (`config/drivers.list`), copies the one pack it needs and
names it in GRUB's configuration; the stick itself unpacks the right one
before the installer starts, so the installer draws on the GPU too. A chip
with no pack is drawn for on the CPU, and a chip the kernel has no driver
for at all (it has Intel's, and a virtual machine's) on the screen as GRUB
left it: slower, and at the size the firmware chose, but there.

A pack's libraries live in `/usr/lib/saule/gl`, not where the system looks
for libraries: the command-line tools bring Ubuntu's Mesa under the same
names, built with LLVM and without the pack's fixes for its chips. Init
names the folder to every Saule program (`SHINE_GL_DIR`) and Shine opens
the pack from there; programs from the tools keep Ubuntu's.

A machine with two graphics chips (a laptop's own and an NVIDIA or AMD
card beside it) is asked about the chip its screen is on first
(`boot_vga`), and a chip whose pack was not built is passed over for the
next.

**AMD and NVIDIA chips** get their drivers as the machine starts
(`init/src/graphics/`): kernel modules kept on the disk and loaded only
where such a chip is, so no other machine pays for them in memory.

- An AMD chip gets `radeon` or `amdgpu`, as its ids say, with the Radeons'
  firmware.
- An NVIDIA chip gets the open driver (nouveau) or NVIDIA's own, as chosen
  in Settings → Displays. Automatic means NVIDIA's own, except on a laptop
  whose second chip it can't power off (anything before Turing), where
  nouveau keeps the battery.
- NVIDIA's own driver comes in two branches: 580 for chips before Turing,
  620 for Turing and later. Only the files a machine's chips take are
  downloaded, onto the data disk (`/data/system/var/lib/graphics`), with
  Settings showing the download's progress.
- NVIDIA's modules are loaded by a copy of init (`/init module`), never by
  init itself. A driver whose start fails can take down the process that
  loaded it, and init going down stops the machine (saule-linux#123).
  While the driver starts, `/data/system/graphics-trying` names it; a start
  that ends with that file still there makes the next one choose the open
  driver, and Settings says why.
- A laptop's second chip is off until an app asks it to draw.

Three packs are built so far: `gen3` (the netbook's GMA 3150), `intel`
(every Intel chip from 2006's GMA X3000 to 2023's Meteor Lake) and `virtual`
(QEMU's). `make drivers DRIVERS=intel` builds one; the stick takes every
one that is built.

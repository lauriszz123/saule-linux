# When something goes wrong

**When graphics misbehave.** GRUB waits a second showing nothing; Esc in
that second (or Shift held) brings up its menu, whose second entry starts
the system with the processor drawing everything (`SHINE_GPU=0`). A
machine that stops while NVIDIA's driver starts can be started without it:
`e` in that menu, and `module_blacklist=nvidia,nvidia_modeset,nvidia_drm`
at the end of the `linux` line. And whatever does not work, Mod+Shift+R (or
Settings, under About) writes **a report** to the USB drive plugged in:
every PCI and USB device with
its ids and the driver that took it, what draws the screen, what the
kernel said, and what the session and its apps printed, which init keeps
in `/run/saule/session.log` (`system/src/report.rs`). For what is slow
rather than broken, an installed system started with a file
`/data/system/diagnose` there (`sudo touch /data/system/diagnose`, and
start it again) has each Saule program note its slow frames and keep a
profile of where its time went, as one started from the stick does; the
report has both. `sudo rm` it to stop.

Reports can also be **sent over the internet** (`system/src/send.rs`):
each is pushed to a private repository as a branch of its own, with git
over SSH. The key that may write there is never in an update, which is
public: it comes once, as `saule-report.key` at the top of a USB drive
(`make usb-image` puts it on the stick), and is taken onto the data disk
the next time a report is made. Without it, reports go to drives only.

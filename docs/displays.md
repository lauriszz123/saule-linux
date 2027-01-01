# Several displays

A display plugged in is used at once: beside the others, each with its own
menu bar and desktops, or mirrored. Settings › Displays arranges them, says
which is the main one, and has each one's resolution, refresh rate and
scale. What was chosen is kept for each display, and for the displays used
together, in `~/.config/saule/displays`.

## One frame, shown in parts

The window manager draws one frame, as large as all the displays laid out,
at one scale: the finest any of them has. Each display shows its part of
it. A display whose own scale is smaller shows a part larger than itself,
made smaller on the way; the finest one is shown pixel for pixel.

```
        frame, 3520 x 1080
┌────────────────────┬────────────────┐
│ eDP-1              │ HDMI-A-1       │
│ 0 0 1920 1080      │ 1920 0         │
│                    │ 1600 900       │
│                    ├────────────────┘
└────────────────────┘
```

Shine does this part (`src/state/console/`, `Displays` in its API):

- `watch.rs` listens for the kernel's word that a display came or went.
  Nothing is polled.
- `several.rs` lights each display and gives it its part when something
  was drawn there, at its own pace.
- A display on another graphics chip (a laptop whose HDMI socket is wired
  to the NVIDIA one) has its part copied to it. That chip is opened only
  once something is plugged into it.
- `spread.rs` has the arithmetic: the parts, and how the pointer crosses.

Until a program calls `Displays.arrange`, every display shows what the
first one does.

## In the window manager

`Screens` (`src/wm/Screens.sau`) knows the displays and lays them out by
what was chosen (`ScreenChoices`, `ScreenLayout`). With one display, or
mirrored, `Screens.several()` is false and nothing here is built.

- `Window.getSize()` is the whole frame. What fills "the screen" asks
  `Screens.size()`, `Screens.box(display)` or `Screens.origin()`.
- A display is named by its id, and the main one is `""`.
- Each display has a row of desktops (`Workspace.display`). One display is
  active: the one whose window has the keyboard, where the launcher, the
  menus and the panels open.
- `DisplayRegions` draws each display's bar and windows in its part. The
  Dock is on the main display and comes to another when the pointer is held
  against the foot of it.
- A window dragged over the edge moves to the other display's desktop and
  the drag goes on there (`Session.across`).
- A display pulled out leaves its desktops to the main one
  (`SpacesFollow`). Back again, it takes them back, with their windows
  where they were.
- With the lid closed and another display lit, the laptop's own is dark and
  the others have it all.

A tablet and a phone always mirror.

## Testing without the hardware

`Headless.setDisplays(rows)` gives a test displays, one text each as
`Displays.list` has them: see `tests/ui/displays_test.sau`.

In QEMU a graphics card with two outputs is `-device
virtio-vga,max_outputs=2`. The second is there once a window or a VNC
client gives it a size. A second card is `-device bochs-display`.

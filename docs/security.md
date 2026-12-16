# Security

The plan follows macOS (see ROADMAP.md, "Security"). Today:

- **Only init is root.** The session runs as an ordinary account,
  `display`, the way macOS runs its WindowServer as `_windowserver`. It
  can use the screen and input devices, through the `video` and `input`
  groups, and its own home, but it can't write system files or read other
  accounts'.
- **Apps are not the window manager's children.** It asks init for one
  (a file dropped in `/run/saule/launcher/requests`, a folder that is its
  account's alone, so the kernel says who is asking), and init starts it
  as the person's account: in neither `video` nor `input`, so it can't
  read the keyboard or the screen behind the window manager's back, and
  with none of the window manager's open files or environment. Only a
  program in `/bin/apps` is started. The apps reach the window manager
  through its services, sockets in `/run/saule/services`: init lets the
  person's account connect to them and nobody but the session publish
  there. They draw with the graphics chip through its render device
  (`render`), which shows nothing on any screen, and play sound
  (`audio`).
- **No way back to root:** the session starts with `no_new_privs`, so
  even a set-uid program can't raise it.
- **It fails closed:** if the account is missing, the session doesn't start
  as root instead. `saule.user=root` has to be passed on purpose.
- The debug shell (`DEBUG=1`) is root, as a debugging tool.

- **The password is root's to read.** What is kept of it is in a file the
  session can't open; the session asks whether a password is right and is
  told yes or no (see [Logging in](logging-in.md)).

Apps are not yet kept from one another, or from the person's files: every
one runs as the person. A sandbox for each is the next step on the
roadmap.

# Contributing to Saule Linux

Bug reports, ideas and pull requests are welcome. For anything large,
open an issue first, so nobody spends time on a change that does not fit.

Saule Linux is three repositories, and a change goes to the one its files
are in:

| Repository | What goes there |
|---|---|
| [saule-linux](https://github.com/lauriszz123/saule-linux) | the kernel's configuration, init, the system service, the installer and updates, pkg, sudo, the Wayland bridge, the web engine, the build |
| [saule-wm](https://github.com/lauriszz123/saule-wm) | the display server and window manager: the desktop, the tablet's home screen, the Dock, Control Centre, the lock screen |
| [saule-linux-apps](https://github.com/lauriszz123/saule-linux-apps) | the apps |

A change that spans two (a setting the window manager reads and an app
shows, say) is a pull request in each, each naming the other.

## Reporting a bug

Say what it ran on (the computer, or QEMU and which `make run-…`), what
was done, what was expected and what happened, and the image's version
(About This System shows it). A photo of the screen helps with anything
drawn wrong.

A security problem is not for a public issue: contact the maintainer
privately through their [GitHub profile](https://github.com/lauriszz123).

## Building and testing

The four checkouts go side by side, set up as the README's
[The repositories](README.md#the-repositories) says. Then:

```sh
make test          # the Rust crates' tests: init, the installer, the system service, …
make run-gui       # the system in a QEMU window
make run-netbook   # QEMU dressed as a netbook; SLOW=1 at about its speed
scripts/qemu-netbook.sh --tablet   # an 800×1280 touchscreen tablet
```

The Saule projects are checked with `saule check` in their folder
(`saule-wm`, each app), and run nested on a desktop with `saule run .`
(see saule-wm's README).

What a change has to show before it is merged:

- It builds, `make test` passes, and `saule check` is clean in every
  project it touches.
- It was tried in QEMU (or on the machine it is for), and the pull
  request says how: what was done and what was seen.
- Code is in the style of the code around it. Comments and documentation
  say what the code does and why, in plain words.

## Pull requests

Open them against `main`. One change a pull request, small enough to read
in one sitting.

## Signing off

Every commit is signed off under the
[Developer Certificate of Origin](https://developercertificate.org/): a
`Signed-off-by:` line with the author's name and email, which
`git commit -s` adds. It says the author wrote the change, or has the
right to hand it in, and that it goes in under this project's license.
A pull request with a commit that is not signed off is not merged.

```
Signed-off-by: Ada Lovelace <ada@example.org>
```

## License

A contribution is licensed under the
[GNU General Public License, version 3](LICENSE), as the rest of the
project is. Everyone taking part is expected to follow the
[Code of Conduct](https://github.com/lauriszz123/saule/blob/main/CODE_OF_CONDUCT.md)
of the Saule project.

#!/usr/bin/env python3
"""What the saule-webkit package depends on (build-wpe.sh's `package`).

Usage: webkit-depends.py PACK ROOT

PACK is the package's tree, ROOT the Ubuntu tree it was built in, made by
pkg. Every library a program or library in PACK links (its ELF NEEDED
entries), and that PACK does not hold itself, is looked for in ROOT; the
package pkg's lists (ROOT/var/lib/pkg/files) say holds it is a dependency.
Then what the engine loads by name, never by link: GStreamer's plugins for
sound and video, glib-networking for TLS, the sandbox's bubblewrap and
D-Bus proxy, the certificates, the MIME database.

Printed as a Depends line: the names, comma-separated, sorted.
"""

import os
import subprocess
import sys

BY_NAME = [
    "glib-networking",
    "ca-certificates",
    "bubblewrap",
    "xdg-dbus-proxy",
    "shared-mime-info",
    "gstreamer1.0-plugins-base",
    "gstreamer1.0-plugins-good",
    "gstreamer1.0-plugins-bad",
    "gstreamer1.0-libav",
    "gstreamer1.0-alsa",
    # libepoxy opens OpenGL by name: the web process makes an EGL display
    # (Mesa's, surfaceless where there is no chip) even to draw on the
    # processor, and stops without one.
    "libegl1",
    "libgles2",
]


def elves(pack):
    for folder, _, files in os.walk(pack):
        for name in files:
            path = os.path.join(folder, name)
            if os.path.islink(path) or not os.path.isfile(path):
                continue
            with open(path, "rb") as f:
                if f.read(4) == b"\x7fELF":
                    yield path


def needed(path):
    out = subprocess.run(["readelf", "-d", path], capture_output=True, text=True).stdout
    for line in out.splitlines():
        if "(NEEDED)" in line and "[" in line:
            yield line.split("[", 1)[1].rstrip("]")


def owners(root):
    """Each file in ROOT, by its path inside ROOT, to the package with it."""
    lists = os.path.join(root, "var/lib/pkg/files")
    found = {}
    for package in os.listdir(lists):
        with open(os.path.join(lists, package), encoding="utf-8", errors="replace") as f:
            for line in f:
                path = line.rstrip("\n")
                if path.startswith(root):
                    path = path[len(root):]
                found[os.path.normpath(path)] = package
    return found


def main():
    pack, root = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    held = set()
    for path in elves(pack):
        held.add(os.path.basename(path))
    for folder, _, files in os.walk(pack):
        held.update(files)
    wanted = set()
    for path in elves(pack):
        wanted.update(name for name in needed(path) if name not in held)
    files = owners(root)
    depends = set(BY_NAME)
    missing = []
    for name in sorted(wanted):
        hit = None
        for lib in ("usr/lib/x86_64-linux-gnu", "lib/x86_64-linux-gnu", "usr/lib", "lib"):
            candidate = os.path.join(root, lib, name)
            if os.path.exists(candidate):
                real = os.path.realpath(candidate)
                inside = "/" + os.path.relpath(real, root)
                hit = files.get(os.path.normpath(inside)) or files.get(os.path.normpath("/" + lib + "/" + name))
                if hit:
                    break
        if hit:
            depends.add(hit)
        else:
            missing.append(name)
    if missing:
        sys.exit("webkit-depends.py: no package has " + ", ".join(missing))
    print(", ".join(sorted(depends)))


if __name__ == "__main__":
    main()

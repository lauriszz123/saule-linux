#!/usr/bin/env bash
# mktools.sh PKG PACKAGES TREE
#
# The command-line tools, unpacked: every package in the folder PACKAGES
# (`make packages`) installed into TREE, laid out as the data disk's
# /data/system is (usr, etc, var, opt, and pkg's own records in
# var/lib/pkg). The stick carries TREE as `tools/`: started from the
# stick, the system runs them from it (init's software.rs), and the
# installer copies it to the disk it installs, so the tools are there at
# the first start rather than unpacked then, which takes the netbook half
# an hour.
#
# What Ubuntu's own scripts would do after unpacking, pkg does not run;
# the one that matters is gathered here: the certificates HTTPS is checked
# against (curl, git, Python).
#
# A package already in TREE at the folder's version is left as it is, so
# building again only changes what the list or the archive changed.

set -euo pipefail

pkg=${1:?usage: mktools.sh PKG PACKAGES TREE}
packages=${2:?}
tree=${3:?}

mkdir -p "$tree"
# What the tree has that the folder does not, or has at another version
# (GNOME Web, which Web replaced; Mesa built against an LLVM the folder
# no longer has), taken away first: the tree is only ever added to
# otherwise, and the folder is what the list says now.
if [ -f "$tree/var/lib/pkg/installed" ]; then
    stale=$(awk -F'\t' 'NR == FNR { kept[$1] = $2; next } !($1 in kept) || kept[$1] != $2 { print $1 }' \
        "$packages/index" "$tree/var/lib/pkg/installed")
    if [ -n "$stale" ]; then
        # shellcheck disable=SC2086
        "$pkg" remove -y --root "$tree" $stale >"$tree.log"
    fi
fi
"$pkg" install --from "$packages" --all -y --root "$tree" >>"$tree.log"

authorities="$tree/usr/share/ca-certificates"
if [ -d "$authorities" ]; then
    mkdir -p "$tree/etc/ssl/certs"
    (cd "$authorities" && find . -name '*.crt' | sed 's#^\./##' | sort) >"$tree/etc/ca-certificates.conf"
    while read -r name; do
        cat "$authorities/$name"
        echo
    done <"$tree/etc/ca-certificates.conf" >"$tree/etc/ssl/certs/ca-certificates.crt"
fi

# What a GTK app needs built from what its packages put down, which their
# scripts would build on Ubuntu (pkg does on a running system): without
# the settings' schemas compiled, a GTK app (GNOME Web) stops at once.
# Built with this machine's own tools, where it has them; the folders
# and files are the tree's.
run() {
    if command -v "$1" >/dev/null 2>&1; then "$@" >/dev/null 2>&1 || true; fi
}
schemas="$tree/usr/share/glib-2.0/schemas"
[ -d "$schemas" ] && run glib-compile-schemas "$schemas"
[ -d "$tree/usr/share/mime/packages" ] && run update-mime-database "$tree/usr/share/mime"
for theme in hicolor Adwaita; do
    [ -d "$tree/usr/share/icons/$theme" ] && run gtk-update-icon-cache -q -f -t "$tree/usr/share/icons/$theme"
done
[ -d "$tree/usr/lib/x86_64-linux-gnu/gio/modules" ] && run gio-querymodules "$tree/usr/lib/x86_64-linux-gnu/gio/modules"

# The loader's cache of where the libraries are (ld.so.cache), which pkg
# makes after it installs and init made at the first start, the screen
# dark for half a minute on the netbook. Made against the tree as its
# root, so the paths in it are the ones the system sees; `-X` leaves the
# packages' own links as they are.
if command -v ldconfig >/dev/null 2>&1; then
    ldconfig -X -r "$tree" -C /etc/ld.so.cache
fi

# The language the person's settings ask for (en_US.UTF-8), made from the
# tree's own descriptions of it: made on the netbook (init's software.rs,
# saule-system's tools.rs, where there is none) it took a minute of its
# processor after every install.
if command -v localedef >/dev/null 2>&1 && [ -d "$tree/usr/share/i18n/locales" ]; then
    mkdir -p "$tree/usr/lib/locale"
    I18NPATH="$tree/usr/share/i18n" localedef --prefix="$tree" -i en_US -f UTF-8 en_US.UTF-8
fi

# mpv's picture: drawn by the processor in a plain Wayland window
# (wlshm), which mpv does not try of itself. The Wayland bridge takes
# windows' pixels in shared memory only, so mpv's OpenGL output finds no
# way in, and in failing over to X11 mpv stopped on an assertion: no
# window at all.
conf="$tree/etc/mpv/mpv.conf"
if [ -f "$conf" ]; then
    sed -i '/^# Saule Linux:/d; /^vo=/d' "$conf"
    printf '%s\n' "# Saule Linux: through the Wayland bridge, which takes shared memory" "vo=wlshm" >>"$conf"
fi

# Which fonts Linux apps' generic families are (config/fonts.conf).
if [ -d "$tree/etc/fonts/conf.d" ]; then
    install -m 0644 "$(dirname "$0")/../config/fonts.conf" "$tree/etc/fonts/conf.d/10-saule.conf"
fi

echo "tools: $tree ($(du -sh "$tree" | cut -f1), $(grep -c . "$tree/var/lib/pkg/installed") packages)"

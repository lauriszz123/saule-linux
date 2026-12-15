#!/usr/bin/env bash
# ============================================================================
# build-wl.sh — Broadcom's own Wi-Fi driver (wl), built for Saule's kernel
# ============================================================================
#
# Usage: build-wl.sh KSRC KOUT MODULES
#
# The Broadcom chips no open driver runs well: the BCM4331 of 2011–2012
# Macs, the BCM4360 and 4352 of 2013–2017 Macs and of PCs, and a few more
# (init/src/broadcom.rs names them). Broadcom's driver is a closed object
# with an open layer around it, which Debian keeps building against new
# kernels (broadcom-sta, non-free); that source is fetched, checked by its
# checksum, and built here as a module.
#
# Installed into MODULES (a `modules_install` tree: MODULES/lib/modules/
# <release>/extra/wl.ko.zst), with Broadcom's licence agreement beside it,
# which must go wherever the driver goes. The module is loaded only on a
# machine with such a chip, by init, never by its alias (which names every
# network chip of its kind).

set -euo pipefail

ksrc=$(realpath "${1:?usage: build-wl.sh KSRC KOUT MODULES}")
kout=$(realpath "${2:?}")
modules=$(realpath -m "${3:?}")

version=6.30.223.271-33
sum=54566e3902dcaab235fb096cf61c3736d46572994a6027762e14d37a9d0ebc99
deb=broadcom-sta-dkms_${version}_amd64.deb

work=$(dirname "$modules")/wl-work
mkdir -p "$work/dl"
if ! echo "$sum  $work/dl/$deb" | sha256sum -c --status 2>/dev/null; then
    curl -fsSL -o "$work/dl/$deb" "https://deb.debian.org/debian/pool/non-free/b/broadcom-sta/$deb"
    echo "$sum  $work/dl/$deb" | sha256sum -c --status || { echo "build-wl.sh: $deb is not the one expected" >&2; exit 1; }
fi

rm -rf "$work/deb" "$work/src"
dpkg-deb -x "$work/dl/$deb" "$work/deb"
cp -r "$work/deb/usr/src/broadcom-sta-"* "$work/src"

make -s -C "$ksrc" O="$kout" M="$work/src" modules 2>&1 | grep -vE 'warning|^\s|^ *[0-9]+ \||note:|In function' || true
[ -f "$work/src/wl.ko" ] || { echo "build-wl.sh: wl.ko was not built" >&2; exit 1; }
make -s -C "$ksrc" O="$kout" M="$work/src" INSTALL_MOD_PATH="$modules" INSTALL_MOD_DIR=extra INSTALL_MOD_STRIP=1 modules_install

release=$(cat "$kout/include/config/kernel.release")
install -m 0644 "$work/deb/usr/share/doc/broadcom-sta-dkms/copyright" "$modules/lib/modules/$release/extra/LICENCE.wl"
echo "wl: broadcom-sta $version, $(du -h "$modules/lib/modules/$release/extra/wl.ko"* | cut -f1)"

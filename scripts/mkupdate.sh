#!/usr/bin/env bash
# ============================================================================
# mkupdate.sh — an update file for systems already installed
# ============================================================================
#
# Usage: mkupdate.sh SAULE_INSTALL ROOT KEY OUT_DIR
#
# ROOT is a stick's folder as `make usb-image` stages it: the kernel, the
# initramfs and the driver packs. They are put in one file, signed with
# the private key KEY (`saule-install bundle`; see install/src/update.rs),
# and named for the version the initramfs says it is, so the name on a
# USB stick says what it will install.

set -euo pipefail

tool=${1:?usage: mkupdate.sh SAULE_INSTALL ROOT KEY OUT_DIR}
root=${2:?}
key=${3:?}
out_dir=${4:?}

# All of the archive is read: `cpio` leaving at the first match would end
# `zcat` with a broken pipe, and this script with it.
version=$(zcat "$root/initramfs.cpio.gz" | cpio -i --quiet --to-stdout etc/saule-release 2>/dev/null | head -n 1 || true)
if [ -z "$version" ]; then
    echo "mkupdate.sh: the initramfs in $root says no version (/etc/saule-release)" >&2
    exit 1
fi

out=$out_dir/saule-linux-$version.update
# The packages of the system's own (PACKAGES_OWN, a folder as `pkg fetch`
# makes: the web engine), carried to the data disk.
if [ -n "${PACKAGES_OWN:-}" ]; then
    "$tool" bundle "$out" "$root" --key "$key" --version "$version" --packages "$PACKAGES_OWN"
else
    "$tool" bundle "$out" "$root" --key "$key" --version "$version"
fi
echo "update: $out ($(du -h "$out" | cut -f1))"

# The graphics files, beside it: each machine downloads those of its own
# chips (install/src/graphics.rs).
for folder in "$root/disk/$version/graphics"/*/; do
    [ -d "$folder" ] || continue
    name=$(basename "$folder")
    graphics=$out_dir/saule-linux-$version-$name.graphics
    "$tool" graphics-bundle "$graphics" "$folder" --name "$name" --key "$key" --version "$version"
    echo "graphics: $graphics ($(du -h "$graphics" | cut -f1))"
done

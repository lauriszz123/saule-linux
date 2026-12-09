#!/usr/bin/env bash
# ============================================================================
# fetch-sound-firmware.sh — what Bay Trail's audio DSP loads when it starts
# ============================================================================
#
# Usage: fetch-sound-firmware.sh OUT_DIR
#
# Bay Trail tablets (the Acer Iconia Tab 8 W1-810 among them) play
# through the chip's audio DSP, the SST, which runs a program the
# kernel's driver loads into it from /lib/firmware/intel. Without it the
# card is not made, and there is no sound at all.
#
# Gathered into OUT_DIR/lib/firmware/intel with its licence, as
# mkinitramfs.sh installs it; pinned by checksum, as the graphics
# firmware is.

set -euo pipefail

out=${1:?usage: fetch-sound-firmware.sh OUT_DIR}
firmware_url=https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain

firmware="
intel/fw_sst_0f28.bin          5226ad60d7bf8f43f16508e13e3b4e8b53e9ab318b6825994bebeb4b96bfc64e
LICENSES/LICENCE.fw_sst_0f28   60fbc9cccb455e1a3306c97db942d6f24fa93664be61d54c497637e6d0e2ae83
"

mkdir -p "$out/dl" "$out/lib/firmware/intel"

echo "$firmware" | while read -r path sum; do
    [ -n "$path" ] || continue
    name=$(basename "$path")
    if [ ! -f "$out/dl/$name" ] || ! echo "$sum  $out/dl/$name" | sha256sum -c --quiet - 2>/dev/null; then
        curl -fsSL "$firmware_url/$path" -o "$out/dl/$name.part"
        mv -f "$out/dl/$name.part" "$out/dl/$name"
    fi
    echo "$sum  $out/dl/$name" | sha256sum -c --quiet - || {
        echo "fetch-sound-firmware.sh: $out/dl/$name is not the file expected" >&2
        exit 1
    }
    install -m 0644 "$out/dl/$name" "$out/lib/firmware/intel/$name"
done

echo "sound firmware: $out ($(du -sh "$out/lib/firmware" | cut -f1))"

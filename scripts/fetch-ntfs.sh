#!/usr/bin/env bash
# ============================================================================
# fetch-ntfs.sh — the tools that make Windows' partition smaller
# ============================================================================
#
# Usage: fetch-ntfs.sh OUT
#
# Fetches ntfs-3g's tools (ntfsresize, ntfscat, and for the tests mkntfs,
# ntfscp and others) with the library they share, and unpacks them under
# OUT. Only the installer has them: they are packed with it on the stick
# (`make usb-image`), and an installed system does not carry them.
#
# This machine's own are not used, since few have them, and so that every
# stick has the ones install/src/shrink's tests were run with.

set -euo pipefail

out=${1:?usage: fetch-ntfs.sh OUT}

if [ ! -x "$out/usr/sbin/ntfsresize" ]; then
    "$(dirname "$0")/fetch-debs.sh" "$out/packages" "$out" ntfs-3g
fi
for tool in usr/sbin/ntfsresize usr/bin/ntfscat; do
    [ -x "$out/$tool" ] || { echo "fetch-ntfs.sh: the package has no $tool" >&2; exit 1; }
done

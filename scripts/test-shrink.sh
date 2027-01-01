#!/usr/bin/env bash
# ============================================================================
# test-shrink.sh — other systems' partitions made smaller, in image files
# ============================================================================
#
# Usage: test-shrink.sh [NAME]
#
# The installer makes room beside Windows or another Linux
# (install/src/shrink). Its tests make real file systems in files under
# build/, shrink them, cut the power at every step and compare every file.
# They need FUSE and what root may do with it, which a user namespace has:
# no root, and no disk of this machine is opened.
#
# The NTFS tools are those the stick carries (scripts/fetch-ntfs.sh).

set -euo pipefail

here=$(realpath "$(dirname "$0")/..")
space=$here/build/shrink-tests
mkdir -p "$space"
trap 'rm -rf "$space"' EXIT

program=$(cd "$here/install" && cargo test --release --no-run --message-format=json 2>/dev/null |
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)

export SAULE_TEST_SHRINK=1 SAULE_TEST_SPACE=$space
export SAULE_NTFS_TOOLS=${SAULE_NTFS_TOOLS:-$here/build/tools/ntfs}
# The mount is under /run, which the namespace has its own of.
unshare -Urm sh -c 'mount -t tmpfs run /run && exec "$@"' sh \
    "$program" --test-threads=1 --nocapture "shrink::${1:-}"

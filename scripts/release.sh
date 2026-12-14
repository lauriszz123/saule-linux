#!/bin/sh
# Publish an update over the internet: a GitHub release of this
# repository, which every Saule Linux machine finds by itself
# (system/src/update.rs) and offers in Settings → General → Software
# Update, with the notes as what is new in it.
#
#   scripts/release.sh NOTES.md [UPDATE-FILE]
#
# NOTES.md is what is new, in Markdown ("## New", "## Fixed", a list of
# "- " lines under each). UPDATE-FILE is a signed update file made by
# `make update`; the newest in build/ when not named. The release is
# tagged `v` and the update's version, holds the update file and
# `release.txt` (what the machines read: the version, the file, its size,
# its SHA-256 and the notes), and is made the latest. See
# docs/releasing.md.
set -eu

notes=${1:-}
update=${2:-}
if [ -z "$notes" ] || [ ! -f "$notes" ]; then
    echo "usage: scripts/release.sh NOTES.md [UPDATE-FILE]" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "$update" ]; then
    update=$(find "$here/build" -maxdepth 1 -name 'saule-linux-*.update' | sort -V | tail -n 1)
fi
if [ -z "$update" ] || [ ! -f "$update" ]; then
    echo "release.sh: no update file: make one with \`make update\`" >&2
    exit 1
fi
if [ "$(head -n 1 "$update")" != "SAULE-UPDATE 1" ]; then
    echo "release.sh: $update is not an update file" >&2
    exit 1
fi
version=$(sed -n '2s/^version //p' "$update")
file=$(basename "$update")
size=$(stat -c %s "$update")
sha=$(sha256sum "$update" | cut -d' ' -f1)
tag="v$version"

out="$here/build/release-$version"
mkdir -p "$out"
{
    echo "SAULE-RELEASE 1"
    echo "version $version"
    echo "file $file"
    echo "size $size"
    echo "sha256 $sha"
    echo "notes"
    echo "# Saule Linux $version"
    echo
    cat "$notes"
} > "$out/release.txt"

if gh release view "$tag" >/dev/null 2>&1; then
    echo "release.sh: $tag is already released" >&2
    exit 1
fi
echo "release.sh: publishing $tag ($file, $size bytes)"
gh release create "$tag" "$update" "$out/release.txt" \
    --title "Saule Linux $version" --notes-file "$notes" --latest
echo "release.sh: done; machines find it within six hours, or at once with Check for Updates"

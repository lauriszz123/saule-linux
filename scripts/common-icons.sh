#!/bin/sh
# The icon font's common part: a copy holding only the icons the system's
# programs name, to go beside the whole font in the image.
#
#   scripts/common-icons.sh OUT FONT SOURCE_DIR...
#
# Every program that shows an icon reads the icon font as it starts, and
# Shine reads every outline of a font before it draws the first: the two
# thousand of Material Icons took a third of a second of a tablet's
# launch, for the few dozen icons drawn. The icons kept are the code
# points (U+E000 to U+F8FF) written in the sources' `.sau` files: uikit's
# `Icons`, the window manager's and the apps'. An icon outside them is
# still drawn, from the whole file, read once it is asked for.
#
# The list is kept beside the part (`Name.codepoints`): the part is made
# again when the icons named change.

set -eu

OUT=$1
FONT=$2
shift 2
[ -f "$FONT" ] || exit 0

name=$(basename "$FONT")
part="$OUT/${name%.*}.common.${name##*.}"
list="$OUT/${name%.*}.codepoints"
mkdir -p "$OUT"

icons=$(for dir in "$@"; do
    [ -d "$dir" ] && find "$dir" -name '*.sau' -exec cat {} +
done | grep -ohE '\b(0[xX][eEfF][0-9a-fA-F]{3}|5[7-9][0-9]{3}|6[0-3][0-9]{3})\b' |
    while read -r n; do
        v=$((n))
        if [ "$v" -ge 57344 ] && [ "$v" -le 63743 ]; then
            printf 'U+%04X\n' "$v"
        fi
    done | sort -u | paste -sd, -)

if [ -z "$icons" ]; then
    echo "common-icons: no icons named in $*" >&2
    exit 0
fi
if [ -f "$part" ] && [ -f "$list" ] && [ "$(cat "$list")" = "$icons" ] && [ "$part" -nt "$FONT" ]; then
    exit 0
fi
rm -f "$part"
COMMON_RANGES="$icons" "$(dirname "$0")/common-fonts.sh" "$OUT" "$FONT"
[ -f "$part" ] && printf '%s' "$icons" >"$list"
echo "common-icons: $(printf '%s' "$icons" | tr ',' '\n' | wc -l) icons kept"

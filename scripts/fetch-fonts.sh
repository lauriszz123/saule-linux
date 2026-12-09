#!/usr/bin/env bash
# ============================================================================
# fetch-fonts.sh — the system's typeface: Inter; and the icon font
# ============================================================================
#
# Usage: fetch-fonts.sh OUT_DIR
#
# Inter (https://rsms.me/inter, SIL Open Font License 1.1) is drawn for
# screens and reads much as the San Francisco of Apple's systems does. It
# is the system's font unless another is chosen in Settings: the window
# manager, every app and the installer draw in it.
#
# The four weights an interface uses go in OUT_DIR, with the licence:
# Regular for text, Medium, SemiBold for headings and the app's name in
# the menu bar, Bold. Pinned by checksum, as the firmware is.
#
# Material Icons (Apache License 2.0) goes beside them as
# MaterialIcons-Regular.ttf, with its licence as LICENSE-MaterialIcons:
# the icons of uikit's `Icon`, for apps that carry no copy of their own.

set -euo pipefail

out=${1:?usage: fetch-fonts.sh OUT_DIR}
version=4.1
url=https://github.com/rsms/inter/releases/download/v$version/Inter-$version.zip
sum=9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e
faces="Inter-Regular Inter-Medium Inter-SemiBold Inter-Bold"

mkdir -p "$out/dl"
zip="$out/dl/Inter-$version.zip"
if [ ! -f "$zip" ]; then
    curl -fsSL "$url" -o "$zip.part"
    mv -f "$zip.part" "$zip"
fi
echo "$sum  $zip" | sha256sum -c --quiet - || {
    echo "fetch-fonts.sh: $zip is not the file expected" >&2
    exit 1
}

python3 -I - "$zip" "$out" $faces <<'EOF'
import os, sys, zipfile
zip_path, out, faces = sys.argv[1], sys.argv[2], sys.argv[3:]
with zipfile.ZipFile(zip_path) as z:
    wanted = {f"extras/ttf/{face}.ttf": f"{face}.ttf" for face in faces}
    wanted["LICENSE.txt"] = "LICENSE.txt"
    for name, saved in wanted.items():
        with z.open(name) as src, open(os.path.join(out, saved), "wb") as dst:
            dst.write(src.read())
EOF

# The icon font, from the release its codepoints were taken from.
icons_version=4.0.0
icons_base=https://github.com/google/material-design-icons/raw/$icons_version
icons_sum=320d3688e085f8485936ee044e694fecb35f3eaf0e68a3efe98bdaf41eaed987
icons_license_sum=58d1e17ffe5109a7ae296caafcadfdbe6a7d176f0bc4ab01e12a689b0499d8bd
fetch_pinned() {
    local url=$1 to=$2 sum=$3
    if [ ! -f "$to" ] || ! echo "$sum  $to" | sha256sum -c --quiet - 2>/dev/null; then
        curl -fsSL "$url" -o "$to.part"
        mv -f "$to.part" "$to"
    fi
    echo "$sum  $to" | sha256sum -c --quiet - || {
        echo "fetch-fonts.sh: $to is not the file expected" >&2
        exit 1
    }
}
fetch_pinned "$icons_base/font/MaterialIcons-Regular.ttf" "$out/MaterialIcons-Regular.ttf" "$icons_sum"
fetch_pinned "$icons_base/LICENSE" "$out/LICENSE-MaterialIcons" "$icons_license_sum"

echo "fonts: $out (Inter $version, Material Icons $icons_version)"

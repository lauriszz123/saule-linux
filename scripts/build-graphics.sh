#!/usr/bin/env bash
# ============================================================================
# build-graphics.sh — what a PC's AMD and NVIDIA chips need, kept on the disk
# ============================================================================
#
# Usage: build-graphics.sh KSRC KOUT OUT
#
# The kernel's drivers for these chips are modules (config/kernel.config),
# loaded only on a machine that has one (init/src/graphics), and read from
# the disk with their firmware, never kept in memory. Into OUT:
#
#   base/                    in every system's `disk/<version>/`
#     modules/<release>/     the kernel's modules, compressed, with
#                            modules.dep and modules.alias; and in
#                            extra/, Broadcom's Wi-Fi driver
#                            (scripts/build-wl.sh)
#     firmware/nvidia/       what nouveau loads (Maxwell 2 on), compressed
#     graphics.list          which graphics files a chip takes
#   amd/                     the Radeons' firmware: radeon's and amdgpu's
#   nvidia-580/, nvidia-620/ NVIDIA's own driver (scripts/build-nvidia.sh)
#
# amd/ and the nvidia-*/ folders are the graphics files: a stick carries
# them all in `disk/<version>/graphics/`, and a release has each as a file
# of its own, which an installed system downloads only for the chips it
# has (scripts/mkgraphics.sh, install/src/graphics.rs).
#
# The firmware is linux-firmware's, fetched from kernel.org and checked by
# its checksum, as fetch-graphics-firmware.sh does Intel's.

set -euo pipefail

ksrc=$(realpath "${1:?usage: build-graphics.sh KSRC KOUT OUT}")
kout=$(realpath "${2:?}")
out=$(realpath -m "${3:?}")
here=$(dirname "$(realpath "$0")")

for tool in zstd depmod modinfo; do
    command -v $tool >/dev/null || { echo "build-graphics.sh: $tool is needed (apt install zstd kmod)" >&2; exit 1; }
done

firmware_version=20261124
firmware_sum=2cabe10253005f55bf4bbc0ebb25c0964d66f7c4121ffa47853ff1e70ea1aa54
firmware_name=linux-firmware-$firmware_version
mkdir -p "$out/dl"
if [ ! -f "$out/dl/$firmware_name.tar.xz" ]; then
    curl -fsSL "https://cdn.kernel.org/pub/linux/kernel/firmware/$firmware_name.tar.xz" \
        -o "$out/dl/$firmware_name.tar.xz.part"
    mv -f "$out/dl/$firmware_name.tar.xz.part" "$out/dl/$firmware_name.tar.xz"
fi
echo "$firmware_sum  $out/dl/$firmware_name.tar.xz" | sha256sum -c --quiet - || {
    echo "build-graphics.sh: $out/dl/$firmware_name.tar.xz is not the file expected" >&2
    exit 1
}
source=$out/src/$firmware_name
if [ ! -d "$source" ]; then
    mkdir -p "$out/src"
    tar -C "$out/src" -xf "$out/dl/$firmware_name.tar.xz" --wildcards \
        "$firmware_name/amdgpu/*" "$firmware_name/radeon/*" "$firmware_name/nvidia/*" \
        "$firmware_name/LICENSES/LICENSE.amdgpu" "$firmware_name/LICENSES/LICENSE.radeon" \
        "$firmware_name/LICENSES/LICENCE.nvidia" "$firmware_name/WHENCE"
fi

# Each file of SOURCE/FOLDER that KEEP (a regular expression on its path)
# allows, compressed into INTO/FOLDER as the kernel reads it (`.zst`), and
# the links WHENCE says to make among them.
compressed() {
    local folder=$1 into=$2 keep=$3 path link target
    mkdir -p "$into"
    (cd "$source" && find "$folder" -type f) | grep -E "$keep" | while read -r path; do
        mkdir -p "$into/$(dirname "$path")"
        zstd -q -19 -f "$source/$path" -o "$into/$path.zst"
    done
    { grep -E "^Link: $folder/" "$source/WHENCE" || true; } | sed 's/^Link: //' | while read -r link _ target; do
        echo "$link" | grep -qE "$keep" || continue
        [ -e "$into/$(dirname "$link")/$target.zst" ] || continue
        mkdir -p "$into/$(dirname "$link")"
        ln -sfn "$target.zst" "$into/$link.zst"
    done
}

# The kernel's modules, as `modules_install` lays them out.
release=$(cat "$kout/include/config/kernel.release")
staged=$out/modules-stage
rm -rf "$staged" "$out/base"
make -s -C "$ksrc" O="$kout" INSTALL_MOD_PATH="$staged" INSTALL_MOD_STRIP=1 modules_install
# Broadcom's own Wi-Fi driver beside them, and the module lists made again
# with it in them.
"$here/build-wl.sh" "$ksrc" "$kout" "$staged"
depmod -b "$staged" "$release"
mkdir -p "$out/base/modules"
cp -a "$staged/lib/modules/$release" "$out/base/modules/"
rm -f "$out/base/modules/$release/build" "$out/base/modules/$release/source"
rm -rf "$staged"

# nouveau's firmware: not the GSP's (nouveau runs Turing and Ampere
# without it, and Ada's are given NVIDIA's own driver), nor the Tegra
# chips', which are not PCs.
compressed nvidia "$out/base/firmware" '^nvidia/(gm|gp1[0-9][0-9]/|gv|tu|ga)'
find "$out/base/firmware" -path '*/gsp/*' -delete
find "$out/base/firmware" -depth -type d -empty -delete
install -m 0644 "$source/LICENSES/LICENCE.nvidia" "$out/base/firmware/nvidia/"

rm -rf "$out/amd"
compressed radeon "$out/amd/firmware" '.'
compressed amdgpu "$out/amd/firmware" '.'
install -m 0644 "$source/LICENSES/LICENSE.radeon" "$out/amd/firmware/radeon/"
install -m 0644 "$source/LICENSES/LICENSE.amdgpu" "$out/amd/firmware/amdgpu/"
echo "amd" >"$out/amd/version"

for branch in 580 620; do
    "$here/build-nvidia.sh" "$branch" "$ksrc" "$kout" "$out/nvidia-$branch"
done

# Which graphics files each chip takes: an NVIDIA chip the current branch
# drives takes it, one only 580 drives that; the rest of NVIDIA's (Kepler
# and before) take none and run on nouveau. `runtimepm` where NVIDIA's
# driver can power the chip off.
{
    echo "# Which graphics files a chip takes (scripts/build-graphics.sh): its PCI"
    echo "# ids, the files' name, and for NVIDIA's whether its own driver can"
    echo "# power the chip off. The first line that matches wins."
    echo "#"
    echo "# vendor:device  graphics  [runtimepm]"
    echo "1002:*  amd"
    awk 'FNR == NR { current[$1] = 1; printf "%s nvidia-620%s\n", $1, ($2 ? " " $2 : ""); next }
         !($1 in current) { printf "%s nvidia-580%s\n", $1, ($2 ? " " $2 : "") }' \
        "$out/nvidia-620/supported" "$out/nvidia-580/supported"
} >"$out/base/graphics.list"

for part in base amd nvidia-580 nvidia-620; do
    echo "graphics: $part $(du -sh "$out/$part" | cut -f1)"
done

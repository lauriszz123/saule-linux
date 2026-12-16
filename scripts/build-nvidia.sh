#!/usr/bin/env bash
# ============================================================================
# build-nvidia.sh — NVIDIA's own driver, built against this kernel
# ============================================================================
#
# Usage: build-nvidia.sh BRANCH KSRC KOUT OUT
#
# BRANCH is one of those pinned below: 580, the last for Maxwell, Pascal
# and Volta (the GeForce 700 to 1000 series), with NVIDIA's closed kernel
# modules; 620, the production branch, for Turing on (RTX 20 and later),
# with the open ones, which those chips are meant to run (Blackwell runs
# no other). The package is fetched from NVIDIA and checked by its
# checksum; its kernel modules are built against KSRC/KOUT; of the rest
# only what drawing through EGL, GLX, Vulkan and GBM needs is kept:
#
#   modules/<name>.ko.zst      nvidia, nvidia-modeset, nvidia-drm
#   load                       the order to load them in, the kernel's own
#                              modules they need first (by name)
#   lib/                       EGL, OpenGL ES, OpenGL through GLX, Vulkan,
#                              and the GBM backend
#   egl/vendor/10_nvidia.json  for libglvnd: EGL's vendor
#   egl/platform/15_nvidia_gbm.json
#                              for libEGL_nvidia: drawing on GBM
#   vulkan/icd.d/nvidia_icd.json, vulkan/implicit_layer.d/nvidia_layers.json
#                              for the Vulkan loader: NVIDIA's driver, and
#                              its layer that keeps a game on NVIDIA's chip
#                              on a laptop with two (`__NV_PRIME_RENDER_OFFLOAD`)
#   firmware/nvidia/<v>/       the GSP firmware of Turing and later (620)
#   supported                  every chip it drives: `vendor:device`, and
#                              `runtimepm` where it can power the chip off
#   version
#
# into OUT, which init/src/graphics loads from the disk on a machine with
# such a chip (see config/kernel.config). NVIDIA's licence allows the
# package to be passed on as it is; it is fetched, never kept in the
# repository.

set -euo pipefail

branch=${1:?usage: build-nvidia.sh BRANCH KSRC KOUT OUT}
ksrc=$(realpath "${2:?}")
kout=$(realpath "${3:?}")
out=${4:?}

declare -A VERSION=([580]=580.196.11 [620]=620.85.02)
declare -A SUM=(
    [580]=ffc99e852d31cc0d01d246a35374c8ff18035b4adb328ead4cd06ef878dac57e
    [620]=7e4d8a1e690ca3d4b9bd5650d19450b864ef970eb4d0a8b3a74dfcb84395e534
)
# Which kernel modules each builds: the closed ones (`kernel`) or the open
# ones (`kernel-open`).
declare -A MODULES=([580]=kernel [620]=kernel-open)
# Whether its chips load GSP firmware: Turing's and later do; 580 is kept
# for the chips before them, which have none.
declare -A GSP=([580]=0 [620]=1)

version=${VERSION[$branch]:-}
[ -n "$version" ] || { echo "build-nvidia.sh: no branch called $branch" >&2; exit 2; }
command -v zstd >/dev/null || { echo "build-nvidia.sh: zstd is needed" >&2; exit 1; }

work=$(realpath -m "$(dirname "$out")")/nvidia-work
name=NVIDIA-Linux-x86_64-$version
mkdir -p "$work/dl"
if [ ! -f "$work/dl/$name.run" ]; then
    curl -fsSL "https://download.nvidia.com/XFree86/Linux-x86_64/$version/$name.run" -o "$work/dl/$name.run.part"
    mv -f "$work/dl/$name.run.part" "$work/dl/$name.run"
fi
echo "${SUM[$branch]}  $work/dl/$name.run" | sha256sum -c --quiet - || {
    echo "build-nvidia.sh: $work/dl/$name.run is not the file expected" >&2
    exit 1
}
pkg=$work/$name
# The kernel the modules were last built against: its configuration and
# its symbols. NVIDIA's make sees no change in them, and kept objects and
# conftest's answers from an older kernel whose structures were laid out
# otherwise: the driver then read a chip's IRQ 32 bytes off and crashed
# (#123). Another kernel, a package unpacked afresh.
kernel_id=$(cat "$kout/.config" "$kout/Module.symvers" "$kout/include/config/kernel.release" | sha256sum | cut -d' ' -f1)
if [ -d "$pkg" ] && [ "$(cat "$pkg/built-for" 2>/dev/null)" != "$kernel_id" ]; then
    rm -rf "$pkg"
fi
if [ ! -d "$pkg" ]; then
    sh "$work/dl/$name.run" -x --target "$pkg.part" >/dev/null
    mv "$pkg.part" "$pkg"
fi

# The kernel modules: no UVM (CUDA's) nor peermem (InfiniBand's).
kernel=$pkg/${MODULES[$branch]}
make -C "$kernel" SYSSRC="$ksrc" SYSOUT="$kout" -j"$(nproc)" \
    NV_EXCLUDE_BUILD_MODULES="nvidia-uvm nvidia-peermem" modules >"$work/build-$branch.log" 2>&1 || {
    tail -30 "$work/build-$branch.log" >&2
    echo "build-nvidia.sh: the kernel modules of $version did not build (see $work/build-$branch.log)" >&2
    exit 1
}
echo "$kernel_id" >"$pkg/built-for"

rm -rf "$out"
mkdir -p "$out/modules" "$out/lib/gbm" "$out/egl/vendor" "$out/egl/platform" \
    "$out/vulkan/icd.d" "$out/vulkan/implicit_layer.d"
order=(nvidia nvidia-modeset nvidia-drm)
needs=()
for module in "${order[@]}"; do
    built=$kernel/$module.ko
    for dep in $(modinfo -F depends "$built" | tr ',' ' '); do
        case " ${order[*]} ${needs[*]:-} " in *" $dep "*) ;; *) needs+=("$dep") ;; esac
    done
    strip --strip-debug -o "$out/modules/$module.ko" "$built"
    zstd -q -19 --rm "$out/modules/$module.ko"
done
{
    for dep in "${needs[@]:-}"; do [ -n "$dep" ] && echo "kernel $dep"; done
    for module in "${order[@]}"; do echo "own $module"; done
} >"$out/load"

# EGL and GLES through libglvnd, and GBM's backend, which the system draws
# with; and for games (Linux apps a launcher or the Dock starts on this
# chip: wayland/src/apps.rs) OpenGL through GLX (libGLX_nvidia,
# libnvidia-glcore) and Vulkan, whose driver is libGLX_nvidia too, with
# its shader compiler (libnvidia-glvkspirv). The drivers open their core
# libraries by name as they start, so they are kept whether or not a
# library names them.
for library in libEGL_nvidia libGLESv2_nvidia libnvidia-eglcore libnvidia-glsi \
    libnvidia-gpucomp libnvidia-tls libnvidia-allocator \
    libGLX_nvidia libnvidia-glcore libnvidia-glvkspirv; do
    [ -f "$pkg/$library.so.$version" ] && install -m 0755 "$pkg/$library.so.$version" "$out/lib/"
done
egl_gbm=$(cd "$pkg" && ls libnvidia-egl-gbm.so.1.* | head -n 1)
install -m 0755 "$pkg/$egl_gbm" "$out/lib/"
ln -s "libEGL_nvidia.so.$version" "$out/lib/libEGL_nvidia.so.0"
ln -s "libGLESv2_nvidia.so.$version" "$out/lib/libGLESv2_nvidia.so.2"
ln -s "libnvidia-allocator.so.$version" "$out/lib/libnvidia-allocator.so.1"
ln -s "libGLX_nvidia.so.$version" "$out/lib/libGLX_nvidia.so.0"
ln -s "$egl_gbm" "$out/lib/libnvidia-egl-gbm.so.1"
ln -s ../libnvidia-allocator.so.1 "$out/lib/gbm/nvidia-drm_gbm.so"
install -m 0644 "$pkg/10_nvidia.json" "$out/egl/vendor/"
install -m 0644 "$pkg/15_nvidia_gbm.json" "$out/egl/platform/"
install -m 0644 "$pkg/nvidia_icd.json" "$out/vulkan/icd.d/"
install -m 0644 "$pkg/nvidia_layers.json" "$out/vulkan/implicit_layer.d/"

# The GSP firmware, where the kernel's request for it looks:
# nvidia/<version>/gsp_*.bin.
if [ "${GSP[$branch]}" = 1 ] && [ -d "$pkg/firmware" ]; then
    mkdir -p "$out/firmware/nvidia/$version"
    for file in "$pkg"/firmware/*.bin; do
        zstd -q -19 "$file" -o "$out/firmware/nvidia/$version/$(basename "$file").zst"
    done
fi

# The chips this branch is for: those it names without sending them to an
# older branch (`legacybranch`).
python3 -I - "$pkg/supported-gpus/supported-gpus.json" >"$out/supported" <<'EOF'
import json, sys
seen = {}
for chip in json.load(open(sys.argv[1]))["chips"]:
    if "subdevid" in chip or "legacybranch" in chip:
        continue
    device = "10de:" + chip["devid"].lower().removeprefix("0x").rjust(4, "0")
    seen[device] = "runtimepm" in chip.get("features", [])
for device, off in sorted(seen.items()):
    print(device, "runtimepm" if off else "")
EOF
echo "$version" >"$out/version"
echo "nvidia $branch: $out ($version, $(du -sh "$out" | cut -f1), $(wc -l <"$out/supported") chips)"

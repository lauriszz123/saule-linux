#!/usr/bin/env bash
# ============================================================================
# build-drivers.sh — graphics driver packs for Saule Linux: Mesa and libdrm
# ============================================================================
#
# What Shine draws on the GPU through on the bare screen: EGL on GBM (no
# X11, no Wayland) and OpenGL ES. Built as one pack per kind of chip, so a
# machine gets only the driver it needs: the system looks at its graphics
# chip and installs that pack (see config/drivers.list for which chip is which).
#
#   gen3       i915: Intel Gen3, the netbook's GMA 3150 (GLES 2 only),
#              without LLVM (scripts/patches/mesa-26.0.8-i915-without-llvm.patch)
#   intel      crocus, iris: Intel Gen4 (GMA X3000) to Meteor Lake, from
#              Mesa 24.0: see MESA_FOR below
#   amd        r300, r600, radeonsi: ATI/AMD Radeon, radeonsi with ACO
#              rather than LLVM, which alone would add ~100 MB; and
#              nouveau, for a GeForce beside a Ryzen's graphics
#   nvidia     nouveau: NVIDIA, the open driver; and crocus and iris, for
#              the Intel chip a laptop's GeForce sits beside, from Mesa
#              24.0 as `intel` is
#
# amd and nvidia go through libglvnd, so that NVIDIA's own driver
# (scripts/build-nvidia.sh), where a machine uses it, draws beside Mesa:
# libEGL is glvnd's, which loads Mesa's (libEGL_mesa) and NVIDIA's by the
# vendor files in egl_vendor.d.
#   virtual    virgl: QEMU's virtio GPU with 3D on, which hands the drawing
#              to the host's GPU
#   software   softpipe alone: no usable GPU, drawn on the CPU
#
# Every pack has softpipe too, so a chip its driver turns down still draws.
# Each is a whole Mesa (libEGL, libGLESv2, libgbm, libgallium) in
# build/drivers/<pack>, prefix /usr with Debian's multiarch libdir, so the
# paths compiled in are the system's. Versions are pinned, and the tarballs
# checked against the hashes below.
#
# libpciaccess is built here too, not taken from the build host: libdrm's
# Intel helper, which the Gen3 driver is written on, finds the chip through
# it, and a pack then carries the library it loads.
#
# Needs meson, ninja and Python's mako and yaml on the build host:
#   apt install meson ninja-build python3-mako python3-yaml
#
# Usage: build-drivers.sh [PACK...]     (default: every pack)
#   OUT=dir   where the packs go (default: build/drivers)

set -euo pipefail

LIBPCIACCESS_VERSION=0.18.1
LIBPCIACCESS_SHA256=4af43444b38adb5545d0ed1c2ce46d9608cc47b31c2387fc5181656765a6fa76
LIBDRM_VERSION=2.4.131
LIBDRM_SHA256=45ba9983b51c896406a3d654de81d313b953b76e6391e2797073d543c5f617d5
LIBGLVND_VERSION=1.7.1
LIBGLVND_SHA256=35e2829c5ade9191a27b11eb152c61ea7886fbb7b6ea76e46a88dd9dcc32b34a
MESA_VERSION=26.0.8

# A pack built from another Mesa than that one.
#
# intel: since 24.1 Mesa's Intel drivers come with shaders written in OpenCL
# C, compiled as Mesa is built, by a compiler that is itself built on LLVM
# and Clang: a gigabyte of build tools for a program the pack then has no
# use for. 24.0 is the last release without them. It knows every Intel chip
# up to Meteor Lake (2023); the ones after need the newer Mesa and the tools.
declare -A MESA_FOR=(
    [intel]=24.0.9
    [nvidia]=24.0.9
)

# The packs that go through libglvnd.
declare -A GLVND=(
    [amd]=1
    [nvidia]=1
)

declare -A MESA_SHA256=(
    [26.0.8]=caf1c0061a68e88dfa74967a7e780c0e85d65b6c4e334cd69095a5dc54ad78bc
    [24.0.9]=51aa686ca4060e38711a9e8f60c8f1efaa516baf411946ed7f2c265cd582ca4c
)

# Each pack's gallium drivers.
declare -A PACKS=(
    [gen3]=i915,softpipe
    [intel]=crocus,iris,softpipe
    [amd]=r300,r600,radeonsi,nouveau,softpipe
    [nvidia]=crocus,iris,nouveau,softpipe
    [virtual]=virgl,softpipe
    [software]=softpipe
)

wanted=("$@")
[ ${#wanted[@]} -gt 0 ] || wanted=(gen3 intel amd nvidia virtual software)
for pack in "${wanted[@]}"; do
    [ -n "${PACKS[$pack]:-}" ] || { echo "build-drivers.sh: no pack called $pack" >&2; exit 2; }
done

patches=$(dirname "$(realpath "$0")")/patches
out=$(realpath -m "${OUT:-build/drivers}")
src=$out/src
libdrm_root=$out/libdrm
libdir=lib/x86_64-linux-gnu

for tool in meson ninja; do
    command -v "$tool" >/dev/null || {
        echo "build-drivers.sh: $tool not found (apt install meson ninja-build python3-mako python3-yaml)" >&2
        exit 1
    }
done
python3 -c 'import mako, yaml' 2>/dev/null || {
    echo "build-drivers.sh: Python's mako and yaml are missing (apt install python3-mako python3-yaml)" >&2
    exit 1
}

mkdir -p "$src"

# Download `url` into the source folder once, and check it every time.
fetch() {
    local url=$1 sum=$2 file
    file=$src/$(basename "$url")
    if [ ! -f "$file" ]; then
        curl -fsSL "$url" -o "$file.part"
        mv -f "$file.part" "$file"
    fi
    echo "$sum  $file" | sha256sum -c --quiet - || {
        echo "build-drivers.sh: $file is not the tarball expected" >&2
        exit 1
    }
    tar -C "$src" -xf "$file"
}

fetch "https://www.x.org/releases/individual/lib/libpciaccess-$LIBPCIACCESS_VERSION.tar.xz" "$LIBPCIACCESS_SHA256"
fetch "https://dri.freedesktop.org/libdrm/libdrm-$LIBDRM_VERSION.tar.xz" "$LIBDRM_SHA256"
fetch "https://gitlab.freedesktop.org/glvnd/libglvnd/-/archive/v$LIBGLVND_VERSION/libglvnd-v$LIBGLVND_VERSION.tar.gz" "$LIBGLVND_SHA256"

# Each Mesa a wanted pack is built from, once. What is changed in one, and
# why, is at the top of each patch for it (patches/mesa-VERSION-*.patch).
# The source was unpacked afresh just now, so each applies to it as it was
# released.
declare -A fetched=()
for pack in "${wanted[@]}"; do
    version=${MESA_FOR[$pack]:-$MESA_VERSION}
    [ -z "${fetched[$version]:-}" ] || continue
    fetched[$version]=1
    fetch "https://archive.mesa3d.org/mesa-$version.tar.xz" "${MESA_SHA256[$version]}"
    for change in "$patches"/mesa-"$version"-*.patch; do
        [ -e "$change" ] || continue
        patch -d "$src/mesa-$version" -p1 --quiet < "$change"
    done
done

# What is built is found by the next thing built through copies of its
# pkg-config files that point into the tree, so it compiles against the
# tree while the paths it bakes in stay the system's /usr.
pc=$out/pkgconfig
rm -rf "$pc" && mkdir -p "$pc"
publish() {
    local f
    for f in "$libdrm_root/usr/$libdir/pkgconfig/"*.pc; do
        sed "s|^prefix=.*|prefix=$libdrm_root/usr|" "$f" > "$pc/$(basename "$f")"
    done
}

# libpciaccess, then libdrm: the kernel's graphics interface, with the
# helpers the drivers use (Intel's, AMD's, NVIDIA's). Built once, into one
# tree; every pack carries a copy.
rm -rf "$libdrm_root"
meson setup --wipe "$out/libpciaccess-build" "$src/libpciaccess-$LIBPCIACCESS_VERSION" \
    --prefix=/usr --libdir="$libdir" --buildtype=release -Dzlib=disabled
ninja -C "$out/libpciaccess-build"
DESTDIR="$libdrm_root" ninja -C "$out/libpciaccess-build" install
rm -f "$libdrm_root/usr/bin/scanpci"
publish

PKG_CONFIG_PATH=$pc meson setup --wipe "$out/libdrm-build" "$src/libdrm-$LIBDRM_VERSION" \
    --prefix=/usr --libdir="$libdir" --buildtype=release \
    -Dintel=enabled -Dradeon=enabled -Damdgpu=enabled -Dnouveau=enabled \
    -Dvmwgfx=disabled -Dtests=false -Dman-pages=disabled \
    -Dvalgrind=disabled -Dcairo-tests=disabled
ninja -C "$out/libdrm-build"
DESTDIR="$libdrm_root" ninja -C "$out/libdrm-build" install

publish

# libglvnd: EGL and GLES only, for the packs that go through it. Its own
# tree, which those packs carry beside libdrm's.
glvnd_root=$out/libglvnd
rm -rf "$glvnd_root"
meson setup --wipe "$out/libglvnd-build" "$src/libglvnd-v$LIBGLVND_VERSION" \
    --prefix=/usr --libdir="$libdir" --buildtype=release \
    -Dx11=disabled -Dglx=disabled -Degl=true -Dgles1=false -Dgles2=true -Dheaders=true
ninja -C "$out/libglvnd-build"
DESTDIR="$glvnd_root" ninja -C "$out/libglvnd-build" install
for f in "$glvnd_root/usr/$libdir/pkgconfig/"*.pc; do
    sed "s|^prefix=.*|prefix=$glvnd_root/usr|" "$f" > "$pc/$(basename "$f")"
done

for pack in "${wanted[@]}"; do
    root=$out/$pack
    rm -rf "$root"
    cp -a "$libdrm_root" "$root"
    glvnd=${GLVND[$pack]:-}
    [ -z "$glvnd" ] || cp -a "$glvnd_root/." "$root/"

    version=${MESA_FOR[$pack]:-$MESA_VERSION}
    drivers=${PACKS[$pack]}
    # What the releases call differently: 24.0 has softpipe under the name
    # of the software drivers together, and its glvnd is a yes or no.
    case $version in
        24.0.*)
            drivers=${drivers//softpipe/swrast}
            on=true off=false differing=() ;;
        *)
            on=enabled off=disabled differing=(-Damd-use-llvm=false) ;;
    esac
    if [ -n "$glvnd" ]; then differing+=(-Dglvnd=$on); else differing+=(-Dglvnd=$off); fi

    PKG_CONFIG_PATH=$pc meson setup --wipe "$out/mesa-build-$pack" "$src/mesa-$version" \
        --prefix=/usr --libdir="$libdir" --buildtype=release -Db_ndebug=true \
        -Dplatforms= -Degl-native-platform=drm \
        -Degl=enabled -Dgbm=enabled -Dgles1=disabled -Dgles2=enabled \
        -Dopengl=true -Dglx=disabled "${differing[@]}" \
        -Dgallium-drivers="$drivers" -Dvulkan-drivers= \
        -Dllvm=disabled \
        -Dgallium-va=disabled -Dvideo-codecs= \
        -Dxmlconfig=disabled -Dexpat=disabled \
        -Dlmsensors=disabled -Dlibunwind=disabled -Dvalgrind=disabled \
        -Dzstd=disabled -Dbuild-tests=false -Dtools=
    ninja -C "$out/mesa-build-$pack"
    DESTDIR="$root" ninja -C "$out/mesa-build-$pack" install
    rm -rf "$root/usr/share/man" "$root/usr/share/doc"
    echo "drivers: $pack in $root (Mesa $version, $(du -sh "$root/usr/$libdir" | cut -f1))"
done

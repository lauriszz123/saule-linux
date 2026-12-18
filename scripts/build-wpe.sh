#!/usr/bin/env bash
# ============================================================================
# build-wpe.sh — the web engine of Saule Linux's browser: WPE WebKit
# ============================================================================
#
# WPE WebKit is WebKit made to be embedded: no toolkit, its pages drawn
# into buffers handed to a "platform" the embedder writes (web/, the
# `saule` platform). It shares WebKitGTK's security releases (the WSA
# advisories at wpewebkit.org/security), so a new stable release is built
# again here and shipped: the version and the tarball's hash are pinned
# below, and are what changes.
#
# Built in an Ubuntu 26.04 tree made by pkg (build/wpe/root), not on the
# build host: the engine then links the very libraries pkg installs on
# the computer (ICU, GStreamer, libsoup), whatever the host has. The tree
# is entered with bubblewrap as an ordinary user; nothing here needs
# root.
#
# What is left out: what a browser on a netbook has no use for (WebDriver,
# speech, gamepads, spell checking, documentation) and the platforms other
# than headless (Wayland, DRM: the `saule` one replaces them), and the
# legacy libwpe API.
#
# The engine's C half, web/src/engine.c (the `saule` platform and the
# flat API the `webengine` Saule package calls), is compiled here too,
# against the same tree, and the lot is packed as a system package of its
# own, `saule-webkit` (build/webkit): installed by pkg on the data disk
# with the Ubuntu libraries it needs, as the stick's other packages are.
# The Saule package opens it when an app starts the engine.
#
# Usage: build-wpe.sh [deps|configure|build|install|engine|test|package|all]
#        (default: all)
#   JOBS=n   parallel compiles (default 6: WebKit's unified sources take
#            about 1.5 GB each)
#   OUT=dir  where the install goes (default: build/wpe/out)

set -euo pipefail

WPE_VERSION=2.54.4
WPE_SHA256=1c26f099933666c14a87424907a67b0cb08263e8ea7c7065af644817c05051f7

here=$(cd "$(dirname "$0")/.." && pwd)
work=$here/build/wpe
root=$work/root
src=$work/wpewebkit-$WPE_VERSION
build=$work/build-$WPE_VERSION
out=${OUT:-$work/out}
jobs=${JOBS:-6}
pkg=${PKG:-$here/pkg/target/x86_64-unknown-linux-musl/release/pkg}

# The tools and the -dev packages, from Ubuntu 26.04.
deps=(
    bash dash coreutils findutils grep sed mawk tar xz-utils gzip diffutils
    patch make binutils gcc g++ libc6-dev cmake ninja-build gperf ruby
    unifdef perl python3 pkg-config file
    libglib2.0-dev libharfbuzz-dev libicu-dev libjpeg-dev libepoxy-dev
    libgcrypt20-dev libsoup-3.0-dev libtasn1-6-dev libxkbcommon-dev
    libxml2-dev libpng-dev libsqlite3-dev libwebp-dev zlib1g-dev
    libfreetype-dev libfontconfig-dev libxslt1-dev libdrm-dev libgbm-dev
    libegl-dev libgles-dev libgstreamer1.0-dev
    libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev
    liblcms2-dev libseccomp-dev libbrotli-dev libpsl-dev libatomic1
)

fetch() {
    mkdir -p "$work"
    local tarball=$work/wpewebkit-$WPE_VERSION.tar.xz
    if [ ! -f "$tarball" ]; then
        curl -fL --proto '=https' -o "$tarball.part" "https://wpewebkit.org/releases/wpewebkit-$WPE_VERSION.tar.xz"
        mv "$tarball.part" "$tarball"
    fi
    echo "$WPE_SHA256  $tarball" | sha256sum -c --quiet
    if [ ! -d "$src" ]; then
        tar -C "$work" -xf "$tarball"
        # Saule's changes to WebKit (scripts/patches/wpewebkit-VERSION-*).
        for patch in "$here"/scripts/patches/wpewebkit-"$WPE_VERSION"-*.patch; do
            [ -f "$patch" ] && patch -d "$src" -p1 --quiet < "$patch"
        done
    fi
}

deps() {
    mkdir -p "$root"
    [ -f "$root/var/lib/pkg/lists/index" ] || "$pkg" update --root "$root"
    "$pkg" install --root "$root" -y "${deps[@]}"
    # Ubuntu's merged /usr, which its base-files would lay out (pkg leaves
    # base-files out): the loader is looked for at /lib64.
    for d in bin sbin lib lib64; do
        [ -e "$root/$d" ] || ln -s "usr/$d" "$root/$d"
    done
    mkdir -p "$root/usr/lib64" "$root/tmp" "$root/src" "$root/build" "$root/out"
    [ -e "$root/usr/lib64/ld-linux-x86-64.so.2" ] ||
        ln -s ../lib/x86_64-linux-gnu/ld-linux-x86-64.so.2 "$root/usr/lib64/ld-linux-x86-64.so.2"
    ldconfig -X -r "$root" 2>/dev/null || true
}

# A command in the tree, the source at /src, the build at /build.
inside() {
    mkdir -p "$build" "$out"
    bwrap --unshare-user --unshare-ipc --unshare-pid --unshare-net \
        --bind "$root" / --dev /dev --proc /proc --tmpfs /tmp \
        --ro-bind "$src" /src --bind "$build" /build --bind "$out" /out \
        --setenv PATH /usr/bin:/usr/sbin --setenv HOME /tmp --setenv LANG C.UTF-8 \
        --chdir /build "$@"
}

configure() {
    inside cmake -S /src -B /build -G Ninja \
        -DPORT=WPE \
        -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/usr \
        -DCMAKE_INSTALL_LIBDIR=lib/x86_64-linux-gnu \
        -DCMAKE_INSTALL_LIBEXECDIR=lib/x86_64-linux-gnu \
        -DENABLE_WPE_PLATFORM=ON \
        -DENABLE_WPE_LEGACY_API=OFF \
        -DENABLE_WPE_PLATFORM_HEADLESS=ON \
        -DENABLE_WPE_PLATFORM_WAYLAND=OFF \
        -DENABLE_WPE_PLATFORM_DRM=OFF \
        -DENABLE_WPE_QT_API=OFF \
        -DENABLE_DOCUMENTATION=OFF \
        -DENABLE_INTROSPECTION=OFF \
        -DENABLE_JOURNALD_LOG=OFF \
        -DENABLE_WEBDRIVER=OFF \
        -DENABLE_SPEECH_SYNTHESIS=OFF \
        -DENABLE_SPELLCHECK=OFF \
        -DENABLE_GAMEPAD=OFF \
        -DENABLE_MINIBROWSER=OFF \
        -DENABLE_BUBBLEWRAP_SANDBOX=ON \
        -DUSE_ATK=OFF \
        -DUSE_FLITE=OFF \
        -DUSE_AVIF=OFF \
        -DUSE_JPEGXL=OFF \
        -DUSE_LIBHYPHEN=OFF \
        -DUSE_LIBBACKTRACE=OFF \
        -DUSE_SYSPROF_CAPTURE=OFF \
        -DUSE_WOFF2=OFF \
        -DBWRAP_EXECUTABLE=/usr/bin/bwrap \
        -DDBUS_PROXY_EXECUTABLE=/usr/bin/xdg-dbus-proxy
}

compile() {
    inside ninja -j "$jobs"
}

install() {
    rm -rf "$out"
    mkdir -p "$out"
    inside env DESTDIR=/out ninja install
    find "$out" -type f \( -name '*.so*' -o -perm -u+x \) -exec strip --strip-unneeded {} + 2>/dev/null || true
    du -sh "$out"
}

what=${1:-all}
# engine.c, as the library the Saule package opens.
engine() {
    local web=$here/web/src
    mkdir -p "$out/usr/lib/x86_64-linux-gnu/saule-web"
    bwrap --unshare-user --unshare-ipc --unshare-pid --unshare-net \
        --bind "$root" / --dev /dev --proc /proc --tmpfs /tmp \
        --ro-bind "$web" /web --bind "$out" /out \
        --setenv PATH /usr/bin:/usr/sbin --setenv HOME /tmp --setenv LANG C.UTF-8 \
        --chdir /tmp \
        gcc -shared -fPIC -O2 -std=gnu11 -Wall -Wextra -Wno-unused-parameter \
            -I/out/usr/include/wpe-webkit-2.0 -I/out/usr/include/wpe-webkit-2.0/wpe-platform \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            -I/usr/include/libsoup-3.0 -I/usr/include/libdrm -I/usr/include/gstreamer-1.0 \
            /web/engine.c /web/extensions.c /web/video.c /web/memory.c -o /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so \
            -L/out/usr/lib/x86_64-linux-gnu -lWPEWebKit-2.0 -lsoup-3.0 -lgio-2.0 -lgobject-2.0 -lglib-2.0 -lgbm -lepoxy -lgstreamer-1.0 \
            -Wl,-z,defs -Wl,--as-needed
    strip --strip-unneeded "$out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so"
    # The process extension WebKit loads into each page's process, beside
    # the engine (webprocess.c), and the scriptlets it runs.
    mkdir -p "$out/usr/lib/x86_64-linux-gnu/saule-web/extensions"
    bwrap --unshare-user --unshare-ipc --unshare-pid --unshare-net \
        --bind "$root" / --dev /dev --proc /proc --tmpfs /tmp \
        --ro-bind "$web" /web --bind "$out" /out \
        --setenv PATH /usr/bin:/usr/sbin --setenv HOME /tmp --setenv LANG C.UTF-8 \
        --chdir /tmp \
        gcc -shared -fPIC -O2 -std=gnu11 -Wall -Wextra -Wno-unused-parameter \
            -I/out/usr/include/wpe-webkit-2.0 -I/usr/include/libsoup-3.0 \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/webprocess.c -o /out/usr/lib/x86_64-linux-gnu/saule-web/extensions/libsaule-web-scriptlets.so \
            -L/out/usr/lib/x86_64-linux-gnu -lWPEWebKit-2.0 -lgobject-2.0 -lglib-2.0 \
            -Wl,-z,defs -Wl,--as-needed
    strip --strip-unneeded "$out/usr/lib/x86_64-linux-gnu/saule-web/extensions/libsaule-web-scriptlets.so"
    command install -m 0644 "$web/scriptlets.js" "$out/usr/lib/x86_64-linux-gnu/saule-web/scriptlets.js"
    echo "engine: $out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so"
}

# web/tests/video_test.c and memory_test.c, against the tree the engine is
# built in; then files_test.c, downloads_test.c, blockers_test.c, scriptlets_test.c and cursor_test.c, on the engine and
# WebKit as installed in $out (WebKit's processes where the library looks
# for them).
test_engine() {
    local web=$here/web
    # LISTS: a folder of ad lists' rules (filters.rs's), compiled too.
    local lists=()
    [ -n "${LISTS:-}" ] && lists=(--ro-bind "$LISTS" /lists)
    bwrap --unshare-user --unshare-ipc --unshare-pid --unshare-net \
        --bind "$root" / --dev /dev --proc /proc --tmpfs /tmp \
        --ro-bind "$web" /web \
        --setenv PATH /usr/bin:/usr/sbin --setenv HOME /tmp --setenv LANG C.UTF-8 \
        --chdir /tmp \
        sh -c 'gcc -O2 -std=gnu11 -Wall -Wextra -Wno-unused-parameter -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include -I/usr/include/gstreamer-1.0 \
            /web/tests/video_test.c /web/src/video.c -o /tmp/video_test \
            -lgstreamer-1.0 -lgobject-2.0 -lglib-2.0 && /tmp/video_test &&
            gcc -O2 -std=gnu11 -Wall -Wextra -Werror /web/tests/memory_test.c /web/src/memory.c -o /tmp/memory_test &&
            /tmp/memory_test'
    bwrap --unshare-user --unshare-ipc --unshare-pid --unshare-net \
        --bind "$root" / --dev /dev --proc /proc --tmpfs /tmp \
        --ro-bind "$web" /web --bind "$out" /out \
        "${lists[@]}" \
        --ro-bind "$out/usr/lib/x86_64-linux-gnu/wpe-webkit-2.0" /usr/lib/x86_64-linux-gnu/wpe-webkit-2.0 \
        --setenv PATH /usr/bin:/usr/sbin --setenv HOME /tmp --setenv LANG C.UTF-8 \
        --setenv LD_LIBRARY_PATH /out/usr/lib/x86_64-linux-gnu \
        --setenv WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS 1 \
        --setenv GIO_USE_PROXY_RESOLVER dummy \
        --chdir /tmp \
        sh -c 'gcc -O2 -std=gnu11 -Wall -Wextra -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/tests/files_test.c -o /tmp/files_test \
            /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so -lglib-2.0 &&
            /tmp/files_test &&
            gcc -O2 -std=gnu11 -Wall -Wextra -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/tests/downloads_test.c -o /tmp/downloads_test \
            /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so -lglib-2.0 &&
            /tmp/downloads_test &&
            gcc -O2 -std=gnu11 -Wall -Wextra -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/tests/blockers_test.c -o /tmp/blockers_test \
            /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so -lglib-2.0 &&
            /tmp/blockers_test &&
            gcc -O2 -std=gnu11 -Wall -Wextra -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/tests/scriptlets_test.c -o /tmp/scriptlets_test \
            /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so -lglib-2.0 &&
            /tmp/scriptlets_test &&
            gcc -O2 -std=gnu11 -Wall -Wextra -Werror \
            -I/usr/include/glib-2.0 -I/usr/lib/x86_64-linux-gnu/glib-2.0/include \
            /web/tests/cursor_test.c -o /tmp/cursor_test \
            /out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so -lglib-2.0 &&
            /tmp/cursor_test'
}

# The install and the engine as saule-webkit, a .deb in build/webkit with
# a line for a package folder's index (`pkg fetch`'s format): what it
# depends on is every Ubuntu package whose library one of its programs
# loads, found through pkg's lists of the tree's files, and what the
# engine loads by name rather than by link (GStreamer's plugins, TLS).
package() {
    local pack=$work/pack dir=$here/build/webkit
    # `install` starts the tree afresh: without the engine built again
    # after it, Web opens no page at all.
    if [ ! -f "$out/usr/lib/x86_64-linux-gnu/saule-web/libsaule-web-engine.so" ]; then
        echo "package: no engine in $out: run $0 engine first" >&2
        exit 1
    fi
    # Newer with every package made (its time, UTC), so that pkg takes it
    # again where an older one is installed: a new engine, or new needs.
    local version=$WPE_VERSION-saule$(date -u +%Y%m%d%H%M)
    local deb=saule-webkit_${version}_amd64.deb
    rm -rf "$pack" && mkdir -p "$pack/DEBIAN" "$dir"
    # Only this build's package in the folder (`make packages` copies it).
    find "$dir" -maxdepth 1 -name 'saule-webkit_*.deb' ! -name "$deb" -delete
    cp -a "$out/usr" "$pack/"
    # What only a program built against WebKit needs.
    rm -rf "$pack/usr/include" "$pack/usr/lib/x86_64-linux-gnu/pkgconfig"
    rm -f "$pack/usr/lib/x86_64-linux-gnu/libWPEWebKit-2.0.so"
    mkdir -p "$pack/usr/share/doc/saule-webkit"
    cp "$src/Source/WebCore/LICENSE-LGPL-2.1" "$src/Source/WebCore/LICENSE-APPLE" "$pack/usr/share/doc/saule-webkit/"
    local depends
    depends=$(python3 -I "$here/scripts/webkit-depends.py" "$pack" "$root")
    local size
    size=$(du -sk "$pack/usr" | cut -f1)
    cat > "$pack/DEBIAN/control" <<CONTROL
Package: saule-webkit
Version: $version
Architecture: amd64
Maintainer: Saule Linux
Installed-Size: $size
Depends: $depends
Section: web
Priority: optional
Description: WPE WebKit for Saule Linux's Web app
 WPE WebKit $WPE_VERSION and the platform Saule apps show its pages through.
CONTROL
    dpkg-deb --root-owner-group -Zxz --build "$pack" "$dir/$deb" >/dev/null
    local sum bytes
    sum=$(sha256sum "$dir/$deb" | cut -d' ' -f1)
    bytes=$(stat -c %s "$dir/$deb")
    printf '%s\t%s\t%s\t\t%s\t%s\t%s\t%s\tweb\t0\t%s\n' saule-webkit "$version" "${depends//, /,}" \
        "pool/saule/$deb" "$sum" "$bytes" "$size" "WPE WebKit for Saule Linux's Web app" > "$dir/index"
    echo "package: $dir/$deb ($((bytes / 1048576)) MB)"
}

case $what in
    deps) fetch; deps ;;
    configure) configure ;;
    build) compile ;;
    install) install ;;
    engine) engine ;;
    test) test_engine ;;
    package) package ;;
    all) fetch; deps; configure; compile; install; engine; package ;;
    *) echo "usage: $0 [deps|configure|build|install|engine|test|package|all]" >&2; exit 2 ;;
esac

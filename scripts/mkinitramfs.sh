#!/usr/bin/env bash
# ============================================================================
# mkinitramfs.sh — assemble the root file system and pack it as an initramfs
# ============================================================================
#
# Usage: mkinitramfs.sh OUTPUT.cpio.gz
#
# Settings come from the environment (the Makefile passes them):
#
#   STAGE          directory to assemble the tree in (wiped first)
#   GEN_INIT_CPIO  the kernel's cpio packer (usr/gen_init_cpio)
#   INIT           the init binary — becomes /init
#   SESSION        the session, built with `saule build` — becomes
#                  /bin/session
#   SAULE_RUNTIME  optional: the saule that the session and the apps run
#                  on, when they were built without one of their own
#                  (`saule build --shared=/bin/saule`) — becomes
#                  /bin/saule, with NATIVE_LIBS in its home,
#                  /usr/lib/saule/native_packages, which init names to
#                  every program as SAULE_HOME
#   ROOTFS         files copied over the tree as they are (etc/, …)
#   BUSYBOX        optional: a BusyBox binary — adds /bin/sh and the usual
#                  tools (debug images)
#   TOOLS_BUSYBOX  optional: a BusyBox binary — the usual tools in /usr/bin,
#                  sh included, for programs to run (a terminal's shell),
#                  and /bin/sh for scripts. Unlike BUSYBOX it does not
#                  give init's root shell on the console
#   NATIVE_LIBS    optional: native Saule packages (.so) the session may
#                  load. With SAULE_RUNTIME they go in its home, once for
#                  every program; without, they travel inside each. Either
#                  way the shared libraries *they* need go in the tree.
#   FS_TOOLS       optional: mke2fs and e2fsck (e2fsprogs), installed in
#                  /sbin: what init makes and checks the data disk with
#   APPS_DIR       optional: a directory of apps built with `saule build`,
#                  installed as /bin/apps/<name>. Not given for a stick,
#                  which keeps them as files beside the initramfs
#   DRIVERS_DIR    optional: a graphics driver pack (scripts/build-drivers.sh,
#                  build/drivers/<pack>): Mesa and libdrm, installed over any
#                  copies of the same libraries brought in for programs.
#                  A stick carries the packs beside the system instead
#                  (mkoverlay.sh), and the installer takes the machine's
#   FONTS          optional: font files, installed at the same path as on
#                  the build host (where Shine looks for them)
#   FONTS_COMMON   optional: a directory of the fonts' common parts
#                  (scripts/common-fonts.sh), installed beside them
#   INTER          optional: the system's typeface (scripts/fetch-fonts.sh),
#                  installed in /usr/share/fonts/truetype/inter, and the
#                  icon font, in /usr/share/fonts/truetype/material
#   WALLPAPERS     optional: a directory of wallpaper photographs (the
#                  window manager's wallpapers/), installed in
#                  /usr/share/saule/wallpapers
#   PKG            optional: pkg (../pkg), installed as /bin/pkg
#   COMMANDS       optional: what a terminal asks the window manager with
#                  (wmctl, and commands/bin's pbcopy, screencapture, …),
#                  each installed as /bin/<its name>
#   SUDO           optional: sudo (../sudo), installed setuid as
#                  /bin/sudo
#   PDF            optional: saule-pdf (../pdf), installed as
#                  /bin/saule-pdf, for Preview
#   TASKS          optional: saule-tasks (../system), installed as
#                  /bin/saule-tasks, for Task Manager
#   SYSTEM         optional: saule-system (../system), installed as
#                  /sbin/saule-system, which init keeps running, with its
#                  DHCP script as /usr/share/saule/dhcp
#   WIFI           optional: a directory holding wpa_supplicant and the
#                  radios' firmware (scripts/fetch-wifi.sh), laid out as
#                  they are installed
#   ALSA           optional: ALSA's own configuration (/usr/share/alsa),
#                  which the sound library reads before it plays anything
#   ZONEINFO       optional: the time zone database (tzdata's
#                  /usr/share/zoneinfo), installed at the same path: what
#                  init tells a zone's time by, and the list of zones the
#                  first-start setup offers
#   GRAPHICS_FIRMWARE  optional: a directory holding what Intel's graphics
#                  chips load when they start
#                  (scripts/fetch-graphics-firmware.sh)
#   SOUND_FIRMWARE optional: a directory holding what Bay Trail's audio
#                  DSP loads (scripts/fetch-sound-firmware.sh)
#   SOUND_ROUTES   optional: how the codecs of tablets are led to their
#                  speakers (config/sound), installed in
#                  /usr/share/saule/sound for saule-system
#   PCI_IDS        optional: the list of what PCI devices are called
#                  (the pci.ids package's /usr/share/misc/pci.ids). The
#                  makers of graphics chips are kept of it, installed at
#                  the same path: how Settings names the machine's chips
#   INSTALL_TOOL   optional: saule-install (../install), installed as
#                  /sbin/saule-install: an installed system applies
#                  updates with it
#   VERSION        optional: the system's version, written to
#                  /etc/saule-release: what Settings says is running
#   BLUETOOTH      optional: a directory holding BlueZ, a D-Bus daemon
#                  for it and Intel's radios' firmware
#                  (scripts/fetch-bluetooth.sh), laid out as they are
#                  installed
#   XKB            optional: XKB's descriptions of keyboard layouts
#                  (xkeyboard-config's /usr/share/X11/xkb), installed at
#                  the same path with the library that reads them
#                  (libxkbcommon): what Shine types by on a keyboard that
#                  isn't a US one, and the list of layouts to choose from
#
# Dynamically linked binaries bring the libraries `ldd` names for them.
# The tree is packed with root as the owner of every file (stage.sh).

set -euo pipefail

output=${1:?usage: mkinitramfs.sh OUTPUT.cpio.gz}

: "${STAGE:?}" "${GEN_INIT_CPIO:?}" "${INIT:?}" "${SESSION:?}" "${ROOTFS:?}"
BUSYBOX=${BUSYBOX:-}
TOOLS_BUSYBOX=${TOOLS_BUSYBOX:-}
NATIVE_LIBS=${NATIVE_LIBS:-}
FS_TOOLS=${FS_TOOLS:-}
FONTS=${FONTS:-}
DRIVERS_DIR=${DRIVERS_DIR:-}
APPS_DIR=${APPS_DIR:-}

# Absolute paths: the packing step below runs from inside the tree.
mkdir -p "$STAGE" "$(dirname "$output")"
output=$(realpath "$output")
STAGE=$(realpath "$STAGE")
GEN_INIT_CPIO=$(realpath "$GEN_INIT_CPIO")

rm -rf "$STAGE"
mkdir -p "$STAGE"/{bin,dev,etc,proc,sys,run,tmp,root}

# add_libraries, add_program, add_drivers, pack_tree.
. "$(dirname "$0")/stage.sh"

add_program "$INIT" /init
add_program "$SESSION" /bin/session

if [ -n "$APPS_DIR" ] && [ -d "$APPS_DIR" ]; then
    for app in "$APPS_DIR"/*; do
        if [ -f "$app" ]; then
            add_program "$app" "/bin/apps/$(basename "$app")"
        fi
    done
fi

for library in $NATIVE_LIBS; do
    add_libraries "$library"
done

# The Saule the image's programs share, and the native packages it loads
# for them. Named but not there is a mistake: no program would start.
if [ -n "${SAULE_RUNTIME:-}" ]; then
    if [ ! -f "$SAULE_RUNTIME" ]; then
        echo "mkinitramfs.sh: SAULE_RUNTIME=$SAULE_RUNTIME does not exist" >&2
        exit 1
    fi
    add_program "$SAULE_RUNTIME" /bin/saule
    mkdir -p "$STAGE/usr/lib/saule/native_packages"
    for library in $NATIVE_LIBS; do
        install -m 0755 "$library" "$STAGE/usr/lib/saule/native_packages/$(basename "$library")"
    done
fi

# What init makes and checks the data disk's file system with.
for tool in $FS_TOOLS; do
    add_program "$tool" "/sbin/$(basename "$tool")"
done

# Each font, and beside it its common part where one was made
# (scripts/common-fonts.sh): what a program reads as it starts.
for font in $FONTS; do
    install -D -m 0644 "$font" "$STAGE$font"
    name=$(basename "$font")
    part="${FONTS_COMMON:-}/${name%.*}.common.${name##*.}"
    if [ -n "${FONTS_COMMON:-}" ] && [ -f "$part" ]; then
        install -D -m 0644 "$part" "$STAGE$(dirname "$font")/$(basename "$part")"
    fi
done

# The system's typeface, its licence beside it, and the common parts.
if [ -n "${INTER:-}" ] && [ -f "$INTER/Inter-Regular.ttf" ]; then
    for font in "$INTER"/Inter-*.ttf; do
        name=$(basename "$font")
        install -D -m 0644 "$font" "$STAGE/usr/share/fonts/truetype/inter/$name"
        part="${FONTS_COMMON:-}/${name%.*}.common.ttf"
        if [ -n "${FONTS_COMMON:-}" ] && [ -f "$part" ]; then
            install -D -m 0644 "$part" "$STAGE/usr/share/fonts/truetype/inter/$(basename "$part")"
        fi
    done
    install -D -m 0644 "$INTER/LICENSE.txt" "$STAGE/usr/share/fonts/truetype/inter/LICENSE.txt"
fi

# The icon font, for apps that carry none (uikit's `IconFont`).
if [ -n "${INTER:-}" ] && [ -f "$INTER/MaterialIcons-Regular.ttf" ]; then
    install -D -m 0644 "$INTER/MaterialIcons-Regular.ttf" "$STAGE/usr/share/fonts/truetype/material/MaterialIcons-Regular.ttf"
    part="${FONTS_COMMON:-}/MaterialIcons-Regular.common.ttf"
    if [ -n "${FONTS_COMMON:-}" ] && [ -f "$part" ]; then
        install -D -m 0644 "$part" "$STAGE/usr/share/fonts/truetype/material/MaterialIcons-Regular.common.ttf"
    fi
    install -D -m 0644 "$INTER/LICENSE-MaterialIcons" "$STAGE/usr/share/fonts/truetype/material/LICENSE"
fi

if [ -n "${WALLPAPERS:-}" ] && [ -d "$WALLPAPERS" ]; then
    for photo in "$WALLPAPERS"/*.jpg; do
        install -D -m 0644 "$photo" "$STAGE/usr/share/saule/wallpapers/$(basename "$photo")"
    done
fi

# What the session asks the machine for: see ../system. Named but not
# there is a mistake, not a choice: the image would start with no sound,
# network, battery or drives, and say nothing of why.
if [ -n "${SYSTEM:-}" ] && [ ! -f "$SYSTEM" ]; then
    echo "mkinitramfs.sh: SYSTEM=$SYSTEM does not exist" >&2
    exit 1
fi
if [ -n "${SYSTEM:-}" ]; then
    add_program "$SYSTEM" /sbin/saule-system
    # Beside it, for anyone to run: what Task Manager asks what is running
    # of. Where it is missing the app says so and shows nothing.
    if [ -n "${TASKS:-}" ] && [ -f "$TASKS" ]; then
        add_program "$TASKS" /bin/saule-tasks
    fi
    # And what Preview has a PDF's pages drawn by.
    if [ -n "${PDF:-}" ] && [ -f "$PDF" ]; then
        add_program "$PDF" /bin/saule-pdf
    fi
    # And the package manager, for the command-line tools.
    if [ -n "${PKG:-}" ] && [ -f "$PKG" ]; then
        add_program "$PKG" /bin/pkg
    fi
    # And the commands for the window manager, where there is no disk to
    # carry them (`make usb` puts them on it).
    for command in ${COMMANDS:-}; do
        if [ -f "$command" ]; then
            add_program "$command" "/bin/$(basename "$command")"
        fi
    done
    # And sudo, setuid root: the one program that is (the disks are
    # mounted without setuid, so it can only be here).
    if [ -n "${SUDO:-}" ] && [ -f "$SUDO" ]; then
        add_program "$SUDO" /bin/sudo
        chmod 4755 "$STAGE/bin/sudo"
    fi
    # And fusermount3, setuid root for the same reason: how a person's
    # programs mount a FUSE file system (Flatpak's document portal, an
    # AppImage), from fuse3 among the tools' packages. Init puts it over
    # the tools' own copy in /usr/bin, which the disk keeps from being
    # setuid (init/src/software.rs).
    if [ -n "${FUSE3:-}" ] && [ -f "$FUSE3" ]; then
        fuse3=$(mktemp -d)
        dpkg-deb -x "$FUSE3" "$fuse3"
        add_program "$fuse3/usr/bin/fusermount3" /bin/fusermount3
        chmod 4755 "$STAGE/bin/fusermount3"
        rm -rf "$fuse3"
    fi
    install -D -m 0755 "$(dirname "$0")/../system/dhcp" "$STAGE/usr/share/saule/dhcp"
    # The command-line tools the system comes with: what saule-system gets
    # from the archive where some are missing (system/src/tools.rs).
    install -D -m 0644 "$(dirname "$0")/../config/packages.list" "$STAGE/usr/share/saule/packages.list"
    # Which fonts Linux apps' generic families are: saule-system puts it
    # among fontconfig's rules (system/src/tools.rs).
    install -D -m 0644 "$(dirname "$0")/../config/fonts.conf" "$STAGE/usr/share/saule/fonts.conf"
    # How mpv draws, put into its settings by saule-system likewise.
    install -D -m 0644 "$(dirname "$0")/../config/mpv.conf" "$STAGE/usr/share/saule/mpv.conf"
    # Web as the system's browser, for Linux apps: a link an app opens
    # (Epic Games' sign-in page) goes through the desktop portal, which
    # opens it in the default browser, and with none showed a chooser
    # of apps that could not open it.
    for entry in "$(dirname "$0")"/../config/applications/*; do
        install -D -m 0644 "$entry" "$STAGE/usr/share/applications/$(basename "$entry")"
    done
    # Accounts of their own, kept on the data disk (system/accounts.sh).
    install -D -m 0755 "$(dirname "$0")/../system/accounts.sh" "$STAGE/sbin/adduser"
    for name in useradd deluser userdel; do
        ln -sf adduser "$STAGE/sbin/$name"
    done
fi

# What Intel's graphics chips load, and the names of graphics chips: of
# the list of every PCI device there is, the makers of graphics chips
# and their devices, without the lines for each board a chip was sold on.
if [ -n "${GRAPHICS_FIRMWARE:-}" ] && [ -d "$GRAPHICS_FIRMWARE/lib/firmware" ]; then
    mkdir -p "$STAGE/lib/firmware"
    cp -a "$GRAPHICS_FIRMWARE/lib/firmware/." "$STAGE/lib/firmware/"
fi
if [ -n "${SOUND_FIRMWARE:-}" ] && [ -d "$SOUND_FIRMWARE/lib/firmware" ]; then
    mkdir -p "$STAGE/lib/firmware"
    cp -a "$SOUND_FIRMWARE/lib/firmware/." "$STAGE/lib/firmware/"
fi
if [ -n "${SOUND_ROUTES:-}" ] && [ -d "$SOUND_ROUTES" ]; then
    for routes in "$SOUND_ROUTES"/*.conf; do
        install -D -m 0644 "$routes" "$STAGE/usr/share/saule/sound/$(basename "$routes")"
    done
fi
if [ -n "${PCI_IDS:-}" ] && [ -f "$PCI_IDS" ]; then
    mkdir -p "$STAGE/usr/share/misc"
    awk -v keep="8086 10de 1002 1af4 1234 15ad 80ee 1b36" '
        BEGIN { n = split(keep, k, " "); for (i = 1; i <= n; i++) want[k[i]] = 1 }
        /^#/ || /^$/ { next }
        /^C / { done = 1 }
        done { next }
        /^[0-9a-f][0-9a-f][0-9a-f][0-9a-f]  / { inside = ($1 in want); if (inside) print; next }
        /^\t[0-9a-f]/ { if (inside) print }
    ' "$PCI_IDS" >"$STAGE/usr/share/misc/pci.ids"
fi

# What applies an update, and which version this is.
if [ -n "${INSTALL_TOOL:-}" ] && [ -f "$INSTALL_TOOL" ]; then
    add_program "$INSTALL_TOOL" /sbin/saule-install
fi
if [ -n "${VERSION:-}" ]; then
    mkdir -p "$STAGE/etc"
    echo "$VERSION" >"$STAGE/etc/saule-release"
    # What the system is, where programs and scripts look (zsh's own
    # zshrc, Python's platform, neofetch and the like). Its tools are
    # Ubuntu's, which some of them want to know.
    cat >"$STAGE/etc/os-release" <<EOF
NAME="Saule Linux"
PRETTY_NAME="Saule Linux $VERSION"
ID=saule
ID_LIKE="ubuntu debian"
VERSION="$VERSION"
VERSION_ID="$VERSION"
HOME_URL="https://github.com/lauriszz123/saule-linux"
EOF
fi

# Wi-Fi: wpa_supplicant with the libraries it loads, and the firmware files.
if [ -n "${WIFI:-}" ] && [ -d "$WIFI" ]; then
    if [ -f "$WIFI/sbin/wpa_supplicant" ]; then
        add_program "$WIFI/sbin/wpa_supplicant" /sbin/wpa_supplicant "$WIFI/lib/extra"
    fi
    for library in "$WIFI"/lib/extra/*; do
        [ -f "$library" ] && install -D -m 0755 "$library" \
            "$STAGE/usr/lib/x86_64-linux-gnu/$(basename "$library")"
    done
    if [ -d "$WIFI/lib/firmware" ]; then
        mkdir -p "$STAGE/lib/firmware"
        cp -a "$WIFI/lib/firmware/." "$STAGE/lib/firmware/"
    fi
fi

# The sound library's configuration: which device "default" is, and how
# each kind of card is set up. Not the files for sound cards' own DSPs.
if [ -n "${ALSA:-}" ] && [ -d "$ALSA" ]; then
    mkdir -p "$STAGE/usr/share/alsa"
    cp -a "$ALSA/." "$STAGE/usr/share/alsa/"
    rm -rf "$STAGE/usr/share/alsa/topology" "$STAGE/usr/share/alsa/ucm" "$STAGE/usr/share/alsa/ucm2"
    # The same without what is in a home, which can name libraries to load:
    # for the apps that change the computer (init/src/launcher.rs).
    sed '/"~\/\.asoundrc"/,/^\t\t\]/{/^\t\t\]/!d}' "$ALSA/alsa.conf" > "$STAGE/usr/share/alsa/alsa-system.conf"
fi

# Every zone's file, the list of them (zone1970.tab) and the countries'
# names (iso3166.tab, which the installer asks by); not the copies
# under other names for old programs, nor the tables nothing here reads.
if [ -n "${ZONEINFO:-}" ] && [ -d "$ZONEINFO" ]; then
    zones=$STAGE/usr/share/zoneinfo
    mkdir -p "$zones"
    cp -a "$ZONEINFO/." "$zones/"
    rm -rf "$zones/posix" "$zones/right" "$zones/localtime" "$zones/posixrules" \
        "$zones/Factory" "$zones/leap-seconds.list" "$zones/leapseconds" \
        "$zones/tzdata.zi" "$zones/zone.tab" "$zones/zonenow.tab"
fi

# Bluetooth: BlueZ's daemon and its command-line client, the bus they
# talk over and its configuration, and the radios' firmware.
if [ -n "${BLUETOOTH:-}" ] && [ -d "$BLUETOOTH/bin" ]; then
    # With the libraries that came with them, and what those load in turn:
    # bluetoothd's libdw needs three more, and without them never started.
    add_program "$BLUETOOTH/bin/bluetoothd" /usr/sbin/bluetoothd "$BLUETOOTH/lib/extra"
    add_program "$BLUETOOTH/bin/bluetoothctl" /usr/bin/bluetoothctl "$BLUETOOTH/lib/extra"
    add_program "$BLUETOOTH/bin/dbus-daemon" /usr/bin/dbus-daemon "$BLUETOOTH/lib/extra"
    for library in "$BLUETOOTH"/lib/extra/*; do
        [ -f "$library" ] && install -D -m 0755 "$library" \
            "$STAGE/usr/lib/x86_64-linux-gnu/$(basename "$library")"
    done
    if [ -d "$BLUETOOTH/lib/firmware" ]; then
        mkdir -p "$STAGE/lib/firmware"
        cp -a "$BLUETOOTH/lib/firmware/." "$STAGE/lib/firmware/"
    fi
fi

# Keyboard layouts, and the library Shine looks for when one is asked for.
# Not the drawings of keyboards nor the lists for other programs' menus.
# Without the library the descriptions are no use, and are left out: the
# system then types as a US keyboard and offers no other.
if [ -n "${XKB:-}" ] && [ -d "$XKB" ]; then
    # All of ldconfig's list is read: awk leaving at the first match would
    # end ldconfig with a broken pipe, and this script with it.
    xkbcommon=$(ldconfig -p | awk '$1 == "libxkbcommon.so.0" && /x86-64/ && !found { print $NF; found = 1 }')
    if [ -n "$xkbcommon" ]; then
        install -D -m 0755 "$(readlink -f "$xkbcommon")" "$STAGE$xkbcommon"
        add_libraries "$xkbcommon"
        layouts=$STAGE/usr/share/X11/xkb
        mkdir -p "$layouts"
        cp -aL "$XKB/." "$layouts/"
        rm -rf "$layouts/geometry" "$layouts"/rules/*.xml "$layouts"/rules/*.dtd
        # Newer libraries look under this name first.
        ln -sfn X11/xkb "$STAGE/usr/share/xkeyboard-config-2"
    else
        echo "mkinitramfs: no libxkbcommon.so.0 here: the image types as a US keyboard only" >&2
    fi
fi

# The graphics drivers. Last, so the pack's libdrm replaces any the host's
# programs brought in.
if [ -n "$DRIVERS_DIR" ]; then
    add_drivers "$DRIVERS_DIR"
fi

cp -r "$ROOTFS/." "$STAGE/"
find "$STAGE" -name .keep -delete

if [ -n "$BUSYBOX" ]; then
    # A debug image: init opens a root shell on the console when the
    # session ends (init/src/session.rs), which no other image does,
    # whatever is in /bin.
    mkdir -p "$STAGE/etc"
    : > "$STAGE/etc/saule-debug-shell"
    add_program "$BUSYBOX" /bin/busybox

    for applet in $("$BUSYBOX" --list); do
        case $applet in
            init | linuxrc | busybox) continue ;;
        esac
        [ -e "$STAGE/bin/$applet" ] || ln -s busybox "$STAGE/bin/$applet"
    done
fi

if [ -n "$TOOLS_BUSYBOX" ]; then
    add_program "$TOOLS_BUSYBOX" /usr/bin/busybox

    for applet in $("$TOOLS_BUSYBOX" --list); do
        case $applet in
            init | linuxrc | busybox) continue ;;
        esac
        [ -e "$STAGE/usr/bin/$applet" ] || ln -s busybox "$STAGE/usr/bin/$applet"
    done
    # Where scripts look for their shell: `#!/bin/sh`.
    [ -e "$STAGE/bin/sh" ] || ln -s ../usr/bin/sh "$STAGE/bin/sh"
fi

# The locale programs are started in (C.UTF-8): in "Try It First" nothing
# else brings one, and GTK, foot and Java then take every accented letter
# for a mistake. An installed system has libc-bin's, and lets go of this.
if [ -d /usr/lib/locale/C.utf8 ]; then
    mkdir -p "$STAGE/usr/lib/locale"
    cp -r /usr/lib/locale/C.utf8 "$STAGE/usr/lib/locale/"
else
    echo "mkinitramfs: no C.utf8 locale here: programs tried from the stick have none" >&2
fi

# Every program in the tree must find its libraries there: one that
# doesn't is a program that never starts, found out on somebody's machine.
"$(dirname "$0")/check-libraries.sh" "$STAGE"

# The console must exist before devtmpfs is mounted: the kernel opens it
# for init's stdin/stdout/stderr.
pack_tree "$output" "nod /dev/console 0600 0 0 c 5 1"

echo "initramfs: $output ($(du -h "$output" | cut -f1))"

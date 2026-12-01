#!/bin/sh
# adduser NAME, useradd NAME: an account of its own, with a home, kept
# across restarts. deluser NAME, userdel NAME: one taken away (its home
# stays, unless -r is given). Run as root (sudo adduser NAME).
#
# The accounts are in /etc/passwd and /etc/group, which init writes in
# memory at every start; so each is kept on the data disk too, in
# /data/system/etc/accounts and accounts.group, which init adds back
# (init/src/software.rs). The person's own account, and the system's, are
# not this script's to change.

set -eu

kept=/data/system/etc/accounts
kept_groups=/data/system/etc/accounts.group
me=$(basename "$0")

say() { echo "$me: $*" >&2; }

if [ "$(id -u)" != 0 ]; then
    say "this changes the system: run it with sudo, as in “sudo $me NAME”."
    exit 1
fi
if [ ! -d /data/system ]; then
    say "there is no data disk to keep accounts on."
    exit 1
fi

remove_home=0
if [ "${1:-}" = "-r" ]; then
    remove_home=1
    shift
fi
name=${1:-}
case "$name" in
    "" | *[!a-z0-9_-]* | [0-9-]*)
        say "usage: $me NAME (lower-case letters, digits, _ and -, not starting with a digit)"
        exit 2 ;;
esac

case "$me" in
adduser | useradd)
    if grep -q "^$name:" /etc/passwd; then
        say "there is an account “$name” already."
        exit 1
    fi
    uid=1001
    while cut -d: -f3 /etc/passwd | grep -qx "$uid" || cut -d: -f3 /etc/group | grep -qx "$uid"; do
        uid=$((uid + 1))
    done
    shell=/bin/sh
    [ -x /bin/zsh ] && shell=/bin/zsh
    home=/data/home/$name
    line="$name:x:$uid:$uid:$name:$home:$shell"
    group="$name:x:$uid:"
    mkdir -p /data/system/etc
    echo "$line" >> "$kept"
    echo "$group" >> "$kept_groups"
    echo "$line" >> /etc/passwd
    echo "$group" >> /etc/group
    mkdir -p "$home"
    chown "$uid:$uid" "$home"
    chmod 0750 "$home"
    echo "Made the account “$name” (uid $uid), with its home in $home."
    ;;
deluser | userdel)
    if ! grep -q "^$name:" "$kept" 2>/dev/null; then
        say "“$name” is not an account made with adduser."
        exit 1
    fi
    for file in "$kept" /etc/passwd; do
        grep -v "^$name:" "$file" > "$file.new" || true
        cat "$file.new" > "$file"
        rm -f "$file.new"
    done
    for file in "$kept_groups" /etc/group; do
        grep -v "^$name:" "$file" > "$file.new" || true
        cat "$file.new" > "$file"
        rm -f "$file.new"
    done
    if [ "$remove_home" = 1 ]; then
        rm -r -- "/data/home/$name"
    fi
    echo "Removed the account “$name”."
    ;;
*)
    say "called as $me, which is none of adduser, useradd, deluser and userdel."
    exit 2 ;;
esac

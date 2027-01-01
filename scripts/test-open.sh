#!/bin/sh
# `open` (commands/bin/open) with a wmctl that only says what it is asked:
# which app each file goes to.
set -eu
open=$(dirname "$(realpath "$0")")/../commands/bin/open
room=$(mktemp -d)
trap 'rm -r "$room"' EXIT
mkdir "$room/bin"
printf '#!/bin/sh\necho "$2"\n' > "$room/bin/wmctl"
chmod +x "$room/bin/wmctl"
touch "$room/a.txt" "$room/Setup.EXE" "$room/a.odt"
export PATH="$room/bin:$PATH" SAULE_OPENERS="$room/openers"

is() {
    said=$(sh "$open" "$room/$1" 2> "$room/wrong") || true
    [ "$said" = "$2" ] || { echo "open $1: \"$said\", not \"$2\""; exit 1; }
}
printf 'odt\twriter\tWriter\t\n' > "$room/openers"
is a.odt writer
is a.txt editor
is Setup.EXE ""
grep -q "needs Wine" "$room/wrong" || { echo "open Setup.EXE does not say what it needs"; exit 1; }
printf 'exe\twine\tWine\t\n' > "$room/openers"
is Setup.EXE wine
echo "open: ok"

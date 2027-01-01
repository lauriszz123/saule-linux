#!/usr/bin/env python3
"""The characters the system's programs draw that the fonts' common parts
(scripts/common-fonts.sh) leave out.

    scripts/common-chars.py FOLDER...

Each such character makes a program read a whole font the first time it
draws it: a whole face is 9 to 22 MB held for as long as the program runs,
and a long frame on a tablet. Prints each one with where it is written,
and exits 1 when there is any, so the build says so. Comments and tests
are passed over; letters of scripts that are only named in their own
writing (a language's name in its own letters) are expected to stay in
the whole files.
"""
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
# Written in their own letters only where a language is named: the whole
# file's, read when that list is shown.
NAMED_SCRIPTS = [(0x0370, 0x03FF), (0x0400, 0x052F), (0x0590, 0x06FF), (0x0E00, 0x0E7F),
                 (0x3040, 0x30FF), (0x4E00, 0x9FFF), (0xAC00, 0xD7AF)]
# Drawn as shapes or as nothing: the globe key (🌐), the clipboard key (📋),
# variation selectors.
NOT_FONTS = [(0x1F310, 0x1F310), (0x1F4CB, 0x1F4CB), (0xFE00, 0xFE0F)]


def ranges():
    text = (HERE / "common-fonts.sh").read_text()
    spans = []
    for line in text.splitlines():
        if line.startswith("RANGES="):
            for start, end in re.findall(r"U\+([0-9A-F]{4,5})(?:-([0-9A-F]{4,5}))?", line):
                spans.append((int(start, 16), int(end or start, 16)))
    return spans


def missing(folders):
    spans = ranges() + NAMED_SCRIPTS + NOT_FONTS
    found = {}
    for folder in folders:
        for path in sorted(pathlib.Path(folder).rglob("*.sau")):
            parts = set(path.parts)
            if "tests" in parts or ".saule" in parts or "build" in parts:
                continue
            for number, line in enumerate(path.read_text(errors="ignore").splitlines(), 1):
                code = line.split("--")[0]
                for ch in code:
                    c = ord(ch)
                    if c > 127 and not any(a <= c <= b for a, b in spans):
                        found.setdefault(c, []).append(f"{path}:{number}")
    return found


def main():
    found = missing(sys.argv[1:])
    for c in sorted(found):
        places = found[c]
        print(f"common-chars: U+{c:04X} {chr(c)} is not in the fonts' common parts "
              f"(scripts/common-fonts.sh), written at {places[0]}"
              + (f" and {len(places) - 1} more" if len(places) > 1 else ""))
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())

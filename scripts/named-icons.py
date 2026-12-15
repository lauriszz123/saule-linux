#!/usr/bin/env python3
"""The icons the system's programs name that the icon font does not have.

    scripts/named-icons.py FONT FOLDER...

An icon is named by its code point (U+E000 to U+F8FF), as uikit's `Icons`
does (`static download: integer = 0xE2C4`) or written in place
(`Icon(0xE5CD)`). One the font has no outline for is drawn as an empty
box. Prints each one with where it is written, and exits 1 when there is
any, so the build says so. Comments are passed over. Without the font
(not yet fetched) there is nothing to check.
"""
import pathlib
import re
import struct
import sys

NAMED = re.compile(r"\b(0[xX][eEfF][0-9a-fA-F]{3}|5[7-9][0-9]{3}|6[0-3][0-9]{3})\b")
# A whole number of five digits is an icon only where an icon is meant.
ICON_LINE = re.compile(r"\b[Ii]con|integer =|glyph")


def covered(font: pathlib.Path) -> set:
    """The code points in the font's Unicode character map (format 4)."""
    data = font.read_bytes()
    tables = struct.unpack(">H", data[4:6])[0]
    for i in range(tables):
        tag, _, offset, _ = struct.unpack(">4sIII", data[12 + 16 * i:28 + 16 * i])
        if tag == b"cmap":
            break
    else:
        return set()
    points = set()
    for i in range(struct.unpack(">H", data[offset + 2:offset + 4])[0]):
        _, _, sub = struct.unpack(">HHI", data[offset + 4 + 8 * i:offset + 12 + 8 * i])
        start = offset + sub
        if struct.unpack(">H", data[start:start + 2])[0] != 4:
            continue
        segments = struct.unpack(">H", data[start + 6:start + 8])[0] // 2
        ends = struct.unpack(f">{segments}H", data[start + 14:start + 14 + 2 * segments])
        starts = struct.unpack(f">{segments}H", data[start + 16 + 2 * segments:start + 16 + 4 * segments])
        for low, high in zip(starts, ends):
            points.update(range(low, high + 1))
    return points


def main() -> int:
    font = pathlib.Path(sys.argv[1])
    if not font.is_file():
        return 0
    have = covered(font)
    missing = 0
    for folder in sys.argv[2:]:
        for path in sorted(pathlib.Path(folder).rglob("*.sau")):
            if "/.saule/" in str(path) or "/tests/" in str(path):
                continue
            for number, line in enumerate(path.read_text(errors="replace").splitlines(), 1):
                code = line.split("--", 1)[0]
                if not ICON_LINE.search(code):
                    continue
                for found in NAMED.findall(code):
                    point = int(found, 0) if found[:2] in ("0x", "0X") else int(found)
                    if 0xE000 <= point <= 0xF8FF and point not in have:
                        print(f"{path}:{number}: U+{point:04X} is not in {font.name}")
                        missing += 1
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main())

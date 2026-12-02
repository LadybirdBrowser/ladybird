#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import struct
import sys

from pathlib import Path

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
LARGEST_ICON_SIZE = 256
ICON_FILE_TYPE = 1
COLOR_PLANES = 1
BITS_PER_PIXEL = 32


def side_length_of_square_png(path: Path, png: bytes) -> int:
    if not png.startswith(PNG_SIGNATURE) or png[12:16] != b"IHDR":
        sys.exit(f"{path} is not a PNG image")
    width, height = struct.unpack(">II", png[16:24])
    if width != height or width > LARGEST_ICON_SIZE:
        sys.exit(f"{path} is {width}x{height}, but an icon image is square and at most {LARGEST_ICON_SIZE} pixels wide")
    return width


def main():
    parser = argparse.ArgumentParser(description="Pack PNG images of different sizes into one Windows icon file")
    parser.add_argument("-o", "--output", required=True, type=Path)
    parser.add_argument("images", nargs="+", type=Path)
    args = parser.parse_args()

    images = []
    for path in args.images:
        png = path.read_bytes()
        images.append((side_length_of_square_png(path, png), png))
    images.sort(key=lambda image: image[0])

    icon_header = struct.pack("<HHH", 0, ICON_FILE_TYPE, len(images))
    directory_entry = struct.Struct("<BBBBHHII")
    image_offset = len(icon_header) + directory_entry.size * len(images)

    directory = b""
    for side_length, png in images:
        side_length_byte = side_length % LARGEST_ICON_SIZE
        directory += directory_entry.pack(
            side_length_byte, side_length_byte, 0, 0, COLOR_PLANES, BITS_PER_PIXEL, len(png), image_offset
        )
        image_offset += len(png)

    args.output.write_bytes(icon_header + directory + b"".join(png for _, png in images))


if __name__ == "__main__":
    main()

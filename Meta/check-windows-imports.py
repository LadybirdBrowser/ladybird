#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Reject startup dependencies on media components omitted from Windows N."""

import argparse
import struct
import sys

from pathlib import Path

OPTIONAL_DLLS = {
    "evr.dll",
    "mf.dll",
    "mfasfsrcsnk.dll",
    "mfcaptureengine.dll",
    "mfcore.dll",
    "mfmediaengine.dll",
    "mfnetcore.dll",
    "mfplat.dll",
    "mfplay.dll",
    "mfreadwrite.dll",
    "mfsensorgroup.dll",
    "msauddecmft.dll",
    "msmpeg2adec.dll",
    "msmpeg2vdec.dll",
    "wmadmod.dll",
    "wmcodecdsp.dll",
    "wmp.dll",
    "wmvcore.dll",
    "wmvdecod.dll",
}


def imports(image):
    def uint32(offset):
        return struct.unpack_from("<I", image, offset)[0]

    pe = uint32(0x3C)
    if image[:2] != b"MZ" or image[pe : pe + 4] != b"PE\0\0":
        raise ValueError("Invalid PE signature")
    section_count, optional_size = struct.unpack_from("<H12xH", image, pe + 6)
    optional = pe + 24
    magic = struct.unpack_from("<H", image, optional)[0]
    if magic == 0x10B:
        directories = optional + 96
        image_base = uint32(optional + 28)
    elif magic == 0x20B:
        directories = optional + 112
        image_base = struct.unpack_from("<Q", image, optional + 24)[0]
    else:
        raise ValueError("Unknown PE optional header")
    directory_count = uint32(directories - 4)
    sections = optional + optional_size
    if directories + directory_count * 8 > sections:
        raise ValueError("Truncated data directories")

    def file_offset(rva, size=1):
        for i in range(section_count):
            address, length, offset = struct.unpack_from("<III", image, sections + i * 40 + 12)
            if address <= rva and rva + size <= address + length:
                position = offset + rva - address
                if position + size <= len(image):
                    return position
        raise ValueError(f"Invalid relative address {rva:#x}")

    def read_directory(index, entry_size, name_offset):
        names = set()
        if index >= directory_count:
            return names
        rva, size = struct.unpack_from("<II", image, directories + index * 8)
        if not rva and not size:
            return names
        start = file_offset(rva, size)
        for entry in range(start, start + size - entry_size + 1, entry_size):
            if not any(image[entry : entry + entry_size]):
                return names
            name_rva = uint32(entry + name_offset)
            if index == 13 and not uint32(entry) & 1:
                name_rva -= image_base
            name = file_offset(name_rva)
            end = image.index(b"\0", name)
            names.add(image[name:end].decode("ascii").lower())
        raise ValueError("Unterminated import directory")

    return read_directory(1, 20, 12), read_directory(13, 32, 4)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()
    executables = 0
    failed = False
    for path in sorted(args.directory.rglob("*")):
        suffix = path.suffix.lower()
        if suffix not in (".dll", ".exe") or not path.is_file():
            continue
        if suffix == ".exe":
            executables += 1
        try:
            required, delayed = imports(path.read_bytes())
        except (OSError, ValueError, struct.error) as error:
            print(f"{path.name}: {error}", file=sys.stderr)
            failed = True
            continue
        if args.verbose:
            print(f"{path.name} imports {', '.join(sorted(required))}")
        if delayed:
            print(f"{path.name} delay-loads {', '.join(sorted(delayed))}")
        for name in sorted(required & OPTIONAL_DLLS):
            print(f"{path.name} requires {name} at startup", file=sys.stderr)
            failed = True
    if not executables:
        print("No executables found", file=sys.stderr)
        return 1
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())

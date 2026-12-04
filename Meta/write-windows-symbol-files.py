#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import os
import shutil
import struct
import sys

from pathlib import Path
from pathlib import PureWindowsPath
from typing import BinaryIO
from typing import Dict
from typing import List
from typing import NamedTuple
from typing import Optional

IMAGE_DEBUG_TYPE_CODEVIEW = 2
PE32_MAGIC = 0x10B
PE32_PLUS_MAGIC = 0x20B
DEBUG_DATA_DIRECTORY = 6
MSF_MAGIC = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0"
PDB_INFO_STREAM = 1
NIL_STREAM_SIZE = 0xFFFFFFFF


class SymbolFileError(Exception):
    pass


class Binary(NamedTuple):
    path: Path
    timestamp: int
    image_size: int
    pdb_guid: Optional[bytes]
    pdb_age: int
    pdb_path: str

    def build_id(self) -> str:
        if self.pdb_guid is None:
            return f"{self.timestamp:08x}{self.image_size:08x}"
        data1, data2, data3 = struct.unpack_from("<IHH", self.pdb_guid)
        return f"{data1:08x}{data2:04x}{data3:04x}{self.pdb_guid[8:].hex()}{self.pdb_age:08x}"

    def pdb_name(self) -> str:
        return PureWindowsPath(self.pdb_path).name


def read_exactly(file: BinaryIO, offset: int, size: int) -> bytes:
    file.seek(offset)
    data = file.read(size)
    if len(data) != size:
        raise SymbolFileError(f"{file.name} ends before offset {offset + size}")
    return data


def read_binary(path: Path) -> Binary:
    with path.open("rb") as file:
        dos_header = read_exactly(file, 0, 64)
        if dos_header[:2] != b"MZ":
            raise SymbolFileError(f"{path} is not a PE file")
        (nt_headers_offset,) = struct.unpack_from("<I", dos_header, 0x3C)
        if read_exactly(file, nt_headers_offset, 4) != b"PE\0\0":
            raise SymbolFileError(f"{path} is not a PE file")

        file_header = read_exactly(file, nt_headers_offset + 4, 20)
        _, section_count, timestamp, _, _, optional_header_size, _ = struct.unpack("<HHIIIHH", file_header)
        optional_header_offset = nt_headers_offset + 24
        optional_header = read_exactly(file, optional_header_offset, optional_header_size)
        (magic,) = struct.unpack_from("<H", optional_header)
        if magic == PE32_PLUS_MAGIC:
            data_directories_offset = 112
        elif magic == PE32_MAGIC:
            data_directories_offset = 96
        else:
            raise SymbolFileError(f"{path} has an unknown optional header")
        (image_size,) = struct.unpack_from("<I", optional_header, 56)
        (data_directory_count,) = struct.unpack_from("<I", optional_header, data_directories_offset - 4)

        pdb_guid: Optional[bytes] = None
        pdb_age = 0
        pdb_path = ""
        if data_directory_count > DEBUG_DATA_DIRECTORY:
            debug_directory_rva, debug_directory_size = struct.unpack_from(
                "<II", optional_header, data_directories_offset + 8 * DEBUG_DATA_DIRECTORY
            )
            sections_offset = optional_header_offset + optional_header_size
            debug_directory_offset = None
            for index in range(section_count):
                section = read_exactly(file, sections_offset + 40 * index, 40)
                virtual_size, virtual_address, raw_size, raw_offset = struct.unpack_from("<IIII", section, 8)
                if virtual_address <= debug_directory_rva < virtual_address + max(virtual_size, raw_size):
                    debug_directory_offset = debug_directory_rva - virtual_address + raw_offset
                    break

            if debug_directory_rva and debug_directory_offset is not None:
                for index in range(debug_directory_size // 28):
                    entry = read_exactly(file, debug_directory_offset + 28 * index, 28)
                    _, _, _, _, entry_type, data_size, _, data_offset = struct.unpack("<IIHHIIII", entry)
                    if entry_type != IMAGE_DEBUG_TYPE_CODEVIEW or data_size < 24:
                        continue
                    codeview = read_exactly(file, data_offset, data_size)
                    if codeview[:4] != b"RSDS":
                        continue
                    pdb_guid = codeview[4:20]
                    (pdb_age,) = struct.unpack_from("<I", codeview, 20)
                    pdb_path = codeview[24:].split(b"\0", 1)[0].decode("utf-8", "replace")
                    break

    return Binary(path, timestamp, image_size, pdb_guid, pdb_age, pdb_path)


def read_pdb_guid(path: Path) -> Optional[bytes]:
    try:
        with path.open("rb") as file:
            superblock = file.read(56)
            if len(superblock) != 56 or not superblock.startswith(MSF_MAGIC):
                return None
            block_size, _, _, directory_size, _, block_map_block = struct.unpack_from("<6I", superblock, 32)
            if block_size < 512:
                return None

            def read_block(index: int) -> bytes:
                return read_exactly(file, index * block_size, block_size)

            directory_block_count = -(-directory_size // block_size)
            directory_blocks = struct.unpack_from(f"<{directory_block_count}I", read_block(block_map_block))
            directory = b"".join(read_block(block) for block in directory_blocks)[:directory_size]

            (stream_count,) = struct.unpack_from("<I", directory)
            if stream_count <= PDB_INFO_STREAM:
                return None
            stream_sizes = struct.unpack_from(f"<{stream_count}I", directory, 4)
            info_stream_size = stream_sizes[PDB_INFO_STREAM]
            if info_stream_size == NIL_STREAM_SIZE or info_stream_size < 28:
                return None
            block_lists_offset = 4 + 4 * stream_count
            for size in stream_sizes[:PDB_INFO_STREAM]:
                if size != NIL_STREAM_SIZE:
                    block_lists_offset += 4 * -(-size // block_size)
            (info_stream_block,) = struct.unpack_from("<I", directory, block_lists_offset)
            return read_block(info_stream_block)[12:28]
    except (OSError, struct.error, SymbolFileError):
        return None


def index_pdbs(directories: List[Path]) -> Dict[str, List[Path]]:
    pdbs: Dict[str, List[Path]] = {}
    for directory in directories:
        for root, subdirectories, files in os.walk(directory):
            subdirectories.sort()
            for name in sorted(files):
                if name.lower().endswith(".pdb"):
                    pdbs.setdefault(name.lower(), []).append(Path(root) / name)
    return pdbs


def find_pdb(binary: Binary, pdbs: Dict[str, List[Path]]) -> Optional[Path]:
    if binary.pdb_guid is None:
        return None
    candidates = []
    recorded_path = Path(binary.pdb_path)
    if recorded_path.is_absolute() and recorded_path.is_file():
        candidates.append(recorded_path)
    candidates += pdbs.get(binary.pdb_name().lower(), [])
    for candidate in candidates:
        if read_pdb_guid(candidate) == binary.pdb_guid:
            return candidate
    return None


def copy_once(source: Path, destination: Path) -> None:
    if not destination.exists():
        shutil.copyfile(source, destination)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Copy the binaries of a Windows install, each with its PDB, into folders named by the build IDs "
        "that crash reports give for them."
    )
    parser.add_argument("--output", required=True, type=Path, help="directory to write the folders to")
    parser.add_argument(
        "--pdb-directory",
        action="append",
        default=[],
        type=Path,
        help="directory to look for PDBs in, along with its subdirectories",
    )
    parser.add_argument("install_directory", type=Path, help="directory that the binaries were installed to")
    args = parser.parse_args()

    binaries = sorted(
        path for path in args.install_directory.rglob("*") if path.is_file() and path.suffix.lower() in (".exe", ".dll")
    )
    if not binaries:
        print(f"error: {args.install_directory} contains no binaries", file=sys.stderr)
        return 1

    pdbs = index_pdbs(args.pdb_directory)
    binaries_with_pdbs = 0
    try:
        for path in binaries:
            binary = read_binary(path)
            folder = args.output / binary.build_id()
            folder.mkdir(parents=True, exist_ok=True)
            copy_once(path, folder / path.name)

            relative_path = path.relative_to(args.install_directory)
            if binary.pdb_guid is None:
                print(f"warning: {relative_path} was linked without a PDB", file=sys.stderr)
                continue
            pdb = find_pdb(binary, pdbs)
            if pdb is None:
                print(f"warning: found no {binary.pdb_name()} that matches {relative_path}", file=sys.stderr)
                continue
            copy_once(pdb, folder / binary.pdb_name())
            binaries_with_pdbs += 1
    except (OSError, struct.error, SymbolFileError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    print(f"Wrote {len(binaries)} binaries to {args.output}, {binaries_with_pdbs} of them with their PDBs")
    return 0


if __name__ == "__main__":
    sys.exit(main())

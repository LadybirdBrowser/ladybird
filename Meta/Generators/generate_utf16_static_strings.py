#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Generates the table of static UTF-16 fly strings.

A static fly string is a string that is known when the engine is built. Its data is in a read-only table, and its
Utf16FlyString is a constant: a tag and the offset of the data in the table. This generator collects the strings from
the lists that a manifest names, lays out the table, and writes:

- the table and its lookup table, for AK to compile (--implementation), and their sizes (--header)
- the offset of every string that a C++ list has, for C++ to find at compile time (--entries)
- the table and a constant for every string, for the ak crate (--rust)

Besides the lists, the manifest can name Libraries/LibWeb/idl_files.cmake, for the names of the property keys that the
Rust bindings of the IDL files it lists make (see Meta/Generators/libweb_bindings/property_keys.py), and
Libraries/LibWeb/CSS/Properties.json, for the names of the attributes of CSSStyleProperties.

The strings of the C++ lists come first in the table, then those of the Rust lists, then the names from the IDL files
and of the CSS properties, so that a change to a Rust list, to an IDL file or to a CSS property changes no offset that
C++ code has, and makes no C++ code compile again but the table itself.

A string that fits a short string (up to 7 ASCII bytes on a 64-bit machine) is never static, as its Utf16FlyString is
already a constant. The Rust output still has a constant for it, so that every listed name can be a `match` pattern.
"""

import argparse
import io
import re
import sys

from pathlib import Path
from typing import TextIO

# Keep these in sync with AK/Utf16StringData.h.
HEADER_SIZE = 16
PAIR_COUNT_SHIFT = 3
FLAG_HAS_UTF16_STORAGE = 1 << 0
FLAG_HAS_HASH = 1 << 1
FLAG_IS_FLY_STRING = 1 << 2
FLAG_CONTAINS_NON_ASCII = 1 << 3

# Keep these in sync with AK/Utf16StringBase.h.
MAX_SHORT_STRING_BYTE_COUNT = 7
STATIC_STRING_TAG = 0x81

CPP_LIST_ENTRY = re.compile(r'__ENUMERATE_\w+\(\s*(\w+)\s*(?:,\s*"((?:[^"\\]|\\.)*)"\s*)?\)')
RUST_LIST_START = re.compile(r"^define_\w+!\s*\{\s*$")
RUST_LIST_ENTRY = re.compile(r'^\s*(\w+)(?:\s*=\s*"((?:[^"\\]|\\.)*)")?\s*,\s*$')


def unescape(string: str) -> str:
    if "\\" not in string:
        return string
    return string.encode("utf-8").decode("unicode_escape").encode("latin-1").decode("utf-8")


def read_list(path: Path) -> list[str]:
    """Returns the strings of a list: the `__ENUMERATE_FOO(name)` and `__ENUMERATE_FOO(name, "string")` entries of a
    C++ header, or the `name,` and `name = "string",` entries of a `define_foo! { ... }` block in a Rust file."""
    text = path.read_text(encoding="utf-8")
    if path.suffix == ".rs":
        strings = []
        in_list = False
        for line in text.splitlines():
            if not in_list:
                in_list = RUST_LIST_START.match(line) is not None
                continue
            if line.startswith("}"):
                in_list = False
                continue
            if match := RUST_LIST_ENTRY.match(line):
                strings.append(unescape(match.group(2)) if match.group(2) is not None else match.group(1))
    else:
        strings = []
        for line in text.splitlines():
            if line.lstrip().startswith("#"):
                continue
            for match in CPP_LIST_ENTRY.finditer(line):
                strings.append(unescape(match.group(2)) if match.group(2) is not None else match.group(1))
    if not strings:
        sys.exit(f"{path}: found no strings")
    return strings


def read_property_key_names(idl_files_list: Path) -> tuple[list[str], list[Path]]:
    """Returns the names of the property keys that the Rust bindings of the IDL files that a list names make, and the
    paths of the IDL files."""
    sys.path.append(str(Path(__file__).resolve().parent.parent))
    from Generators.libweb_bindings.context import GenerationContext
    from Generators.libweb_bindings.property_keys import property_key_names
    from Generators.libweb_bindings.property_keys import read_idl_files

    modules = read_idl_files(idl_files_list)
    if not modules:
        sys.exit(f"{idl_files_list}: found no IDL files")
    return sorted(property_key_names(GenerationContext(modules))), [module.path for module in modules]


def read_manifest(manifest: Path, source_root: Path) -> list[Path]:
    paths = []
    for line in manifest.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#"):
            paths.append(source_root / line)
    return paths


def utf16_code_units(string: str) -> list[int]:
    data = string.encode("utf-16-le", "surrogatepass")
    return [data[i] | (data[i + 1] << 8) for i in range(0, len(data), 2)]


def is_short_string(string: str) -> bool:
    return len(string) <= MAX_SHORT_STRING_BYTE_COUNT and string.isascii()


def string_hash(code_units: list[int]) -> int:
    """AK::string_hash()."""
    mask = 0xFFFFFFFF
    value = 0
    for code_unit in code_units:
        value = (value + code_unit) & mask
        value = (value + (value << 10)) & mask
        value ^= value >> 6
    value = (value + (value << 3)) & mask
    value ^= value >> 11
    value = (value + (value << 15)) & mask
    return value


def lookup_signature(units: list[int]) -> int:
    """Keep in sync with signature() in AK/Rust/FFI."""
    length = len(units)
    if length == 1:
        return (units[0] * 0x9E3779B9) & 0xFFFFFFFF

    def pair(index: int) -> int:
        return units[index] | (units[index + 1] << 16)

    value = ((pair(0) ^ length) * 0x9E3779B9) & 0xFFFFFFFF
    value = ((value >> 16) | (value << 16)) ^ pair(length - 2)
    result = ((value * 0x85EBCA6B) ^ (pair(length // 2 - 1) * 0xC2B2AE35)) & 0xFFFFFFFF
    return result ^ (result >> 16)


def code_point_count(string: str) -> int:
    # NB: Python strings hold a lone surrogate as one code point, as AK counts it.
    return len(string)


class StaticString:
    def __init__(self, string: str, offset: int):
        self.string = string
        self.code_units = utf16_code_units(string)
        self.has_utf16_storage = any(code_unit > 0xFF for code_unit in self.code_units)
        self.hash = string_hash(self.code_units)
        # The offset of the string's data in the table, in 8-byte words.
        self.offset = offset

    def flags(self) -> int:
        flags = FLAG_HAS_HASH | FLAG_IS_FLY_STRING
        if self.has_utf16_storage:
            flags |= FLAG_HAS_UTF16_STORAGE
            # Static storage is read-only. Prepopulate the pair count even for BMP-only text.
            pairs = len(self.code_units) - code_point_count(self.string)
            flags |= (pairs + 1) << PAIR_COUNT_SHIFT
        elif any(code_unit > 0x7F for code_unit in self.code_units):
            flags |= FLAG_CONTAINS_NON_ASCII
        return flags

    def size_in_words(self) -> int:
        storage_size = len(self.code_units) * (2 if self.has_utf16_storage else 1)
        return (HEADER_SIZE + storage_size + 7) // 8

    def header(self) -> list[int]:
        """The fields of the string's Utf16StringDataHeader."""
        return [1, len(self.code_units), self.hash, self.flags()]

    def storage(self) -> list[list[int]]:
        """The code units of the string, in the groups that each fill a 32-bit word of the table."""
        per_group = 2 if self.has_utf16_storage else 4
        storage_groups = (self.size_in_words() * 8 - HEADER_SIZE) // 4
        units = self.code_units + [0] * (storage_groups * per_group - len(self.code_units))
        return [units[i : i + per_group] for i in range(0, len(units), per_group)]

    def raw(self) -> int:
        return (self.offset << 8) | STATIC_STRING_TAG


class Table:
    def __init__(self, cpp_strings: list[str], rust_strings: list[str], idl_strings: list[str]):
        # Every listed string once, short ones too: those of the C++ lists, then those that only a Rust list has, then
        # those that only the IDL files have.
        cpp_strings_in_order = sorted(set(cpp_strings), key=utf16_code_units)
        rust_strings_in_order = sorted(set(rust_strings) - set(cpp_strings), key=utf16_code_units)
        idl_strings_in_order = sorted(set(idl_strings) - set(cpp_strings) - set(rust_strings), key=utf16_code_units)
        self.all_strings = cpp_strings_in_order + rust_strings_in_order + idl_strings_in_order
        self.static_strings: list[StaticString] = []
        offset = 0
        for string in self.all_strings:
            if is_short_string(string):
                continue
            static_string = StaticString(string, offset)
            self.static_strings.append(static_string)
            offset += static_string.size_in_words()
        self.size_in_words = offset
        self.by_string = {static_string.string: static_string for static_string in self.static_strings}
        self.cpp_static_strings = [
            self.by_string[string] for string in cpp_strings_in_order if string in self.by_string
        ]

    def lookup_table(self) -> list[int]:
        """Each nonempty slot holds eight bits of the signature and the offset plus one."""
        size = 16
        while size < len(self.static_strings) * 2:
            size *= 2
        entries = [0] * size
        for string in self.static_strings:
            signature = lookup_signature(string.code_units)
            index = signature & (size - 1)
            while entries[index]:
                index = (index + 1) & (size - 1)
            if string.offset + 1 > 0xFFFFFF:
                raise ValueError("Static string data exceeds the 24-bit offset range")
            entries[index] = (signature & 0xFF000000) | (string.offset + 1)
        return entries


GENERATED_NOTICE = "This file is generated by Meta/Generators/generate_utf16_static_strings.py. Do not edit it."


def cpp_string_literal(string: str) -> str:
    out = []
    for byte in string.encode("utf-8", "surrogatepass"):
        if byte in (0x22, 0x5C):
            out.append("\\" + chr(byte))
        elif 0x20 <= byte < 0x7F:
            out.append(chr(byte))
        else:
            out.append(f"\\{byte:03o}")
    return '"' + "".join(out) + '"'


def write_header(out: TextIO, table: Table) -> None:
    out.write(f"""// {GENERATED_NOTICE}

#pragma once

#include <AK/Types.h>

namespace AK::Detail {{

// The size of the data of all static strings, in 8-byte words.
inline constexpr size_t UTF16_STATIC_STRING_DATA_SIZE_IN_WORDS = {table.size_in_words};
inline constexpr size_t UTF16_STATIC_STRING_COUNT = {len(table.static_strings)};

}}
""")


def write_entries(out: TextIO, table: Table) -> None:
    out.write(f"""// {GENERATED_NOTICE}

#pragma once

#include <AK/Types.h>

namespace AK::Detail {{

struct Utf16StaticStringEntry {{
    char const* utf8;
    u32 utf8_length;
    // The offset of the string's data in the table, in 8-byte words.
    u32 offset;
}};

// Every static string that a C++ list has, in the order of its UTF-8 bytes, for a lookup at compile time.
inline constexpr Utf16StaticStringEntry utf16_static_string_entries[] = {{
""")
    for static_string in sorted(table.cpp_static_strings, key=lambda s: s.string.encode("utf-8", "surrogatepass")):
        utf8_length = len(static_string.string.encode("utf-8", "surrogatepass"))
        out.write(f"    {{ {cpp_string_literal(static_string.string)}, {utf8_length}, {static_string.offset} }},\n")
    out.write("""};

}
""")


def write_implementation(out: TextIO, table: Table) -> None:
    out.write(f"""// {GENERATED_NOTICE}

#include <AK/Utf16StaticStringTable.h>
#include <AK/Utf16StringData.h>

// The code units of a string, in the order they have in memory: L for Latin-1 storage, and W for UTF-16 storage.
#if __BYTE_ORDER__ == __ORDER_LITTLE_ENDIAN__
#    define L(a, b, c, d) (static_cast<u32>(a) | (static_cast<u32>(b) << 8) | (static_cast<u32>(c) << 16) | (static_cast<u32>(d) << 24))
#    define W(a, b) (static_cast<u32>(a) | (static_cast<u32>(b) << 16))
#else
#    define L(a, b, c, d) (static_cast<u32>(d) | (static_cast<u32>(c) << 8) | (static_cast<u32>(b) << 16) | (static_cast<u32>(a) << 24))
#    define W(a, b) (static_cast<u32>(b) | (static_cast<u32>(a) << 16))
#endif

namespace AK::Detail {{

// NB: The table has C linkage, as Rust code reads it too.
extern "C" {{

// Each string is a Utf16StringDataHeader with the string's code units after it, padded to 8 bytes.
// NB: This is extern, as a constant has internal linkage without an earlier declaration, which Windows does not have.
alignas(8) extern constinit u32 const g_utf16_static_string_data[] = {{
""")
    for static_string in table.static_strings:
        out.write(f"    // {static_string.offset}: {cpp_string_literal(static_string.string)}\n")
        header = static_string.header()
        out.write(
            "    " + ", ".join(f"{field:#x}" if index in (3, 4) else str(field) for index, field in enumerate(header))
        )
        out.write(",\n   ")
        macro = "W" if static_string.has_utf16_storage else "L"
        out.writelines(f" {macro}({', '.join(str(unit) for unit in group)})," for group in static_string.storage())
        out.write("\n")
    out.write("""};

}

static_assert(sizeof(g_utf16_static_string_data) == UTF16_STATIC_STRING_DATA_SIZE_IN_WORDS * 8);

}
""")


def rust_string_literal(string: str) -> str:
    out = []
    for character in string:
        if character in ('"', "\\"):
            out.append("\\" + character)
        elif 0x20 <= ord(character) < 0x7F:
            out.append(character)
        else:
            out.append(f"\\u{{{ord(character):x}}}")
    return '"' + "".join(out) + '"'


def write_rust(out: TextIO, table: Table) -> None:
    words = []
    for static_string in table.static_strings:
        words.extend(str(field) for field in static_string.header())
        function = "w" if static_string.has_utf16_storage else "l"
        words.extend(f"{function}([{', '.join(str(unit) for unit in group)}])" for group in static_string.storage())

    out.write(f"""// {GENERATED_NOTICE}

/// The size of the data of every static string, in 32-bit words.
pub(crate) const UTF16_STATIC_STRING_DATA_LENGTH: usize = {len(words)};

/// The code units of a string with Latin-1 storage, in the order they have in memory.
#[cfg(any(not(ladybird_links_ak), windows))]
const fn l(bytes: [u8; 4]) -> u32 {{
    u32::from_ne_bytes(bytes)
}}

/// The code units of a string with UTF-16 storage, in the order they have in memory.
#[cfg(any(not(ladybird_links_ak), windows))]
#[allow(dead_code)]
const fn w(units: [u16; 2]) -> u32 {{
    if cfg!(target_endian = "little") {{
        (units[0] as u32) | ((units[1] as u32) << 16)
    }} else {{
        (units[1] as u32) | ((units[0] as u32) << 16)
    }}
}}

#[cfg(any(not(ladybird_links_ak), windows))]
#[repr(C, align(8))]
pub(crate) struct Utf16StaticStringData(pub(crate) [u32; UTF16_STATIC_STRING_DATA_LENGTH]);

/// The data of every static string: a `Utf16StringDataHeader` with the string's code units after it, padded to 8
/// bytes. It has the same content as AK's table, for where this crate cannot read AK's: without AK, as in the tests
/// of a crate, and on Windows, where AK's table is behind a function.
#[cfg(any(not(ladybird_links_ak), windows))]
#[rustfmt::skip]
pub(crate) static UTF16_STATIC_STRING_DATA: Utf16StaticStringData = Utf16StaticStringData([
""")
    out.writelines(
        "    " + " ".join(f"{word}," for word in words[index : index + 6]) + "\n" for index in range(0, len(words), 6)
    )
    out.write("]);\n\n")

    entries = table.lookup_table()
    lengths = [len(string.code_units) for string in table.static_strings]
    out.write(f"""/// The read-only index used by AK's shared intern table.
#[doc(hidden)]
pub const STATIC_STRING_LENGTHS: std::ops::RangeInclusive<usize> = {min(lengths)}..={max(lengths)};

#[doc(hidden)]
#[rustfmt::skip]
pub static STATIC_STRING_LOOKUP: [u32; {len(entries)}] = [
""")
    out.writelines(
        "    " + " ".join(f"{entry:#x}," for entry in entries[index : index + 8]) + "\n"
        for index in range(0, len(entries), 8)
    )
    out.write("];\n\n")

    # NB: These are constants and no statics, so that a binary only has them if its code looks a string up when it runs.
    #     The entries hold no pointers, so that loading such a binary does not have to change them.
    sorted_strings = sorted(table.static_strings, key=lambda s: s.string.encode("utf-8", "surrogatepass"))
    out.write(
        "/// The static strings one after another, in the order of their UTF-8 bytes, for a lookup at compile time.\n"
    )
    out.write("pub(crate) const UTF16_STATIC_STRING_NAMES: &str = concat!(\n")
    for static_string in sorted_strings:
        out.write(f"    {rust_string_literal(static_string.string)},\n")
    out.write(");\n\n")
    out.write("/// Where each of UTF16_STATIC_STRING_NAMES ends, and the offset of the data of the static string.\n")
    out.write("#[allow(clippy::large_const_arrays)]\n")
    out.write(f"pub(crate) const UTF16_STATIC_STRING_ENTRIES: [(u32, u32); {len(sorted_strings)}] = [\n")
    end = 0
    for static_string in sorted_strings:
        end += len(static_string.string.encode("utf-8", "surrogatepass"))
        out.write(f"    ({end}, {static_string.offset}),\n")
    out.write("];\n\n")

    for index, string in enumerate(table.all_strings):
        out.write(f"/// {rust_string_literal(string)}\n")
        if string in table.by_string:
            # SAFETY (of the generated code): The offset is that of the string's data.
            value = f"unsafe {{ crate::Utf16FlyString::from_static_string_offset({table.by_string[string].offset}) }}"
        else:
            value = f"crate::Utf16FlyString::from_short_ascii_literal({rust_string_literal(string)})"
        out.write(f"pub const S{index}: crate::Utf16FlyString = {value};\n")
        if string in table.by_string:
            raw = f"({table.by_string[string].offset} << crate::STATIC_STRING_OFFSET_SHIFT) | crate::STATIC_STRING_TAG"
        else:
            raw = f"crate::short_ascii_literal_raw({rust_string_literal(string)})"
        out.write(f"pub const R{index}: usize = {raw};\n")

    out.write("""
/// The `Utf16FlyString` of a string literal, as a constant. A listed string can also be a pattern in a `match`.
///
/// The string must be a static string (one that a list in Meta/static-fly-string-sources.txt has), or, where the
/// constant is not a pattern, a string that fits a short string.
#[macro_export]
macro_rules! fly_string {
""")
    for index, string in enumerate(table.all_strings):
        out.write(f"    ({rust_string_literal(string)}) => {{ $crate::static_fly_strings::S{index} }};\n")
    out.write("""    ($string:literal) => { const { $crate::Utf16FlyString::from_short_ascii_literal($string) } };
}

/// The raw word of the `Utf16FlyString` of a string literal, as a constant: what `raw_identity()` gives. Use it for a
/// constant, and to match a raw word. A listed string can be a pattern in a `match`.
///
/// The string must be a static string (one that a list in Meta/static-fly-string-sources.txt has), or, where the
/// constant is not a pattern, a string that fits a short string.
#[macro_export]
macro_rules! fly_string_raw {
""")
    for index, string in enumerate(table.all_strings):
        out.write(f"    ({rust_string_literal(string)}) => {{ $crate::static_fly_strings::R{index} }};\n")
    out.write("""    ($string:literal) => { const { $crate::short_ascii_literal_raw($string) } };
}
""")


def write_if_changed(path: Path, write, table: Table) -> None:
    """Writes the file only if its content changes, so that nothing that depends on it builds again."""
    out = io.StringIO()
    write(out, table)
    content = out.getvalue()
    if path.exists() and path.read_text(encoding="utf-8") == content:
        return
    with open(path, "w", encoding="utf-8", newline="\n") as file:
        file.write(content)


def depfile_path(path: Path) -> str:
    return str(path).replace("\\", "/").replace(" ", "\\ ")


def dependencies(inputs: list[Path]) -> list[Path]:
    """The files that the outputs depend on: the inputs and the Python modules of the generator."""
    meta = Path(__file__).resolve().parent.parent
    modules = {
        Path(file).resolve() for module in list(sys.modules.values()) if (file := getattr(module, "__file__", None))
    }
    return inputs + sorted(module for module in modules if module.is_relative_to(meta))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest", required=True, type=Path, help="The file that names the lists of strings")
    parser.add_argument("--source-root", required=True, type=Path, help="The directory the manifest's paths are in")
    parser.add_argument("--header", type=Path)
    parser.add_argument("--entries", type=Path)
    parser.add_argument("--implementation", type=Path)
    parser.add_argument("--rust", type=Path)
    parser.add_argument("--depfile", type=Path, help="Writes the files that the outputs depend on, for the build")
    parser.add_argument(
        "--cargo-dependencies", action="store_true", help="Prints the files that the outputs depend on, for cargo"
    )
    arguments = parser.parse_args()

    cpp_strings = []
    rust_strings = []
    idl_strings = []
    inputs = [arguments.manifest]
    for path in read_manifest(arguments.manifest, arguments.source_root):
        inputs.append(path)
        if path.name == "idl_files.cmake":
            names, idl_files = read_property_key_names(path)
            idl_strings.extend(names)
            inputs.extend(idl_files)
        elif path.name == "Properties.json":
            sys.path.append(str(Path(__file__).resolve().parent.parent))
            from Generators.libweb_bindings.css_properties import css_property_attributes

            idl_strings.extend(sorted({attribute for attribute, _ in css_property_attributes(path)}))
        elif path.suffix == ".rs":
            rust_strings.extend(read_list(path))
        else:
            cpp_strings.extend(read_list(path))
    table = Table(cpp_strings, rust_strings, idl_strings)

    outputs = []
    for path, write in (
        (arguments.header, write_header),
        (arguments.entries, write_entries),
        (arguments.implementation, write_implementation),
        (arguments.rust, write_rust),
    ):
        if path is not None:
            write_if_changed(path, write, table)
            outputs.append(path)

    if arguments.depfile is not None:
        with open(arguments.depfile, "w", encoding="utf-8", newline="\n") as depfile:
            depfile.write(" ".join(depfile_path(path) for path in outputs) + ":")
            depfile.writelines(f" \\\n {depfile_path(path)}" for path in dependencies(inputs))
            depfile.write("\n")
    if arguments.cargo_dependencies:
        for path in dependencies(inputs):
            print(f"cargo:rerun-if-changed={path}")


if __name__ == "__main__":
    main()

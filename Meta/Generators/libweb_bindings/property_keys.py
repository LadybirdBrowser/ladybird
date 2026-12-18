# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""The names of the properties that the Rust bindings get and define with a constant key.

A key is a constant only for a name that fits a short string or that is a static string. So
Meta/Generators/generate_utf16_static_strings.py puts every name that this module gives in AK's table of static
strings, and the bindings generator checks that it uses no other name for a constant key.
"""

import re

from pathlib import Path

from Generators.generate_utf16_static_strings import is_short_string
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.operations import operation_is_default_to_json
from Utils.webidl_parser import Module
from Utils.webidl_parser import parse_module

IDL_FILES_LIST_ENTRY = re.compile(r"^libweb_js_bindings\(([\w/]+)\)$", re.MULTILINE)

# The names of the constant keys that the generated code uses.
used_property_key_names: set[str] = set()


def property_key_names(context: GenerationContext) -> set[str]:
    """The names that the generated code may use for a constant key: the members of the dictionaries, the attributes
    of an interface with a [Default] toJSON(), and the [Replaceable] and [PutForwards] attributes with the attributes
    they forward to."""
    names = set()
    for dictionary in context.dictionaries.values():
        names.update(member.name for member in dictionary.members)
    for interface in context.interfaces.values():
        if any(operation_is_default_to_json(operation) for operation in interface.regular_operations):
            names.update(attribute.name for attribute in interface.regular_attributes)
        for attribute in interface.regular_attributes:
            if "Replaceable" in attribute.extended_attributes:
                names.add(attribute.name)
            if put_forwards := attribute.extended_attributes.get("PutForwards"):
                names.update((attribute.name, put_forwards))
    return names


def read_idl_files(idl_files_list: Path) -> list[Module]:
    """The modules of the IDL files that Libraries/LibWeb/idl_files.cmake names. An IDL file that the build generates
    is not in the source tree, and is left out."""
    modules = []
    for match in IDL_FILES_LIST_ENTRY.finditer(idl_files_list.read_text(encoding="utf-8")):
        path = idl_files_list.parent / f"{match.group(1)}.idl"
        if path.exists():
            modules.append(parse_module(path, path.read_text(encoding="utf-8")))
    return modules


def rust_property_key(name: str) -> str:
    """A `&'static PropertyKey` of the name, as a constant. The key is a string key, which is the key of the name
    only if the name is not an array index, as no IDL identifier is."""
    assert not name[:1].isdigit(), f"{name} could be an array index"
    used_property_key_names.add(name)
    return f'const {{ &PropertyKey::from_constant_string("{name}") }}'


def names_that_are_no_constants(context: GenerationContext) -> list[str]:
    """The names that the generated code uses for a constant key, but that are neither short nor in AK's table."""
    names = property_key_names(context)
    return sorted(name for name in used_property_key_names if name not in names and not is_short_string(name))

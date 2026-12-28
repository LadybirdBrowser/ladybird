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
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Module
from Utils.webidl_parser import parse_module

IDL_FILES_LIST_ENTRY = re.compile(r"^libweb_js_bindings\(([\w/]+)\)$", re.MULTILINE)

# The names of the constant keys that the generated code uses.
used_property_key_names: set[str] = set()


def property_key_names(context: GenerationContext) -> set[str]:
    """The names that the generated code may use for a constant key: the members of the dictionaries, and the names of
    the interfaces and namespaces and of all their members, which the static tables of the properties of their objects
    have. An attribute that [PutForwards] forwards to is a member of another interface."""
    names = set()
    for dictionary in context.dictionaries.values():
        names.update(member.name for member in dictionary.members)
    for interface in context.interfaces.values():
        names.add(interface.name)
        names.update(legacy_window_aliases(interface))
        if legacy_factory_function := interface.extended_attributes.get("LegacyFactoryFunction"):
            names.add(legacy_factory_function.partition("(")[0].strip())
        names.update(constant.name for constant in interface.constants)
        for attribute in interface.regular_attributes + interface.static_attributes:
            names.add(attribute.name)
            if put_forwards := attribute.extended_attributes.get("PutForwards"):
                names.add(put_forwards)
        names.update(operation.name for operation in interface.regular_operations + interface.static_operations)
        for operation in (
            interface.named_property_getter,
            interface.named_property_setter,
            interface.named_property_deleter,
            interface.indexed_property_getter,
            interface.indexed_property_setter,
        ):
            if operation is not None and operation.name:
                names.add(operation.name)
    return names


def legacy_window_aliases(interface: Interface) -> list[str]:
    """The names of the other properties of a window that hold the interface object,
    https://webidl.spec.whatwg.org/#LegacyWindowAlias"""
    alias = interface.extended_attributes.get("LegacyWindowAlias")
    if not alias:
        return []
    if alias.startswith("(") and alias.endswith(")"):
        return [name.strip() for name in alias[1:-1].split(",")]
    return [alias]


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

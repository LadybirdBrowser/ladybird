# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""The names of the properties that the Rust bindings get and define with a constant key.

A key is a constant only for a name that fits a short string or that is a static string. So
Meta/Generators/generate_utf16_static_strings.py puts every name that this module gives in AK's table of static
strings.
"""

import re

from pathlib import Path

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.operations import operation_is_default_to_json
from Utils.webidl_parser import Module
from Utils.webidl_parser import parse_module

IDL_FILES_LIST_ENTRY = re.compile(r"^libweb_js_bindings\(([\w/]+)\)$", re.MULTILINE)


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

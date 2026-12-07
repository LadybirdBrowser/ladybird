# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import List
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import add_header_includes_for_type
from Generators.libweb_bindings.cpp_types import cpp_name
from Generators.libweb_bindings.cpp_types import cpp_type
from Generators.libweb_bindings.default_values import cpp_default_value_conversion
from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.utils import string_to_cpp_enum_name
from Utils.utils import underlying_type_for_enum
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import Enumeration


def write_enumeration_definition(out: TextIO, enumeration: Enumeration) -> None:
    out.write(f"enum class {enumeration.name} : {underlying_type_for_enum(len(enumeration.values))} {{\n")
    for value in enumeration.values:
        out.write(f"    {string_to_cpp_enum_name(value)},\n")
    out.write("};\n\n")


def write_dictionary_declaration(
    out: TextIO,
    dictionary: Dictionary,
    includes: GeneratedIncludes,
    context: GenerationContext,
) -> None:
    parent_dictionary = context.dictionary_parent(dictionary)
    if parent_dictionary is not None:
        includes.add_binding(parent_dictionary.path.stem)

    parent = f" : public {dictionary.parent_name}" if dictionary.parent_name else ""
    out.write(f"struct {dictionary.name}{parent} {{\n")
    for member in dictionary.members:
        add_header_includes_for_type(member, includes, context)

        default_value = ""
        if member.default_value is not None:
            default_value = f" {cpp_default_value_conversion(member, context)} "
        member_cpp_type = cpp_type(member, context)
        if member.required and member.default_value is None:
            out.write(f"    {member_cpp_type} {cpp_name(member)};\n")
        else:
            out.write(f"    {member_cpp_type} {cpp_name(member)} {{{default_value}}};\n")

    # NB: A dictionary is traced through its members, so that a GC::Function can capture it.
    includes.add("LibGC/CaptureTraits.h")
    if dictionary.members or dictionary.parent_name:
        out.write("\n    void visit_edges(auto& visitor) const\n    {\n")
        if dictionary.parent_name:
            out.write(f"        {dictionary.parent_name}::visit_edges(visitor);\n")
        for member in dictionary.members:
            out.write(f"        GC::visit_capture_member(visitor, {cpp_name(member)});\n")
        out.write("    }\n")
    else:
        out.write("\n    void visit_edges(auto&) const { }\n")
    out.write("};\n\n")


def dictionaries_in_dependency_order(dictionaries: List[Dictionary], context: GenerationContext) -> List[Dictionary]:
    local_dictionaries = {dictionary.name: dictionary for dictionary in dictionaries}
    emitted: set[str] = set()
    visiting: set[str] = set()
    ordered_dictionaries: List[Dictionary] = []

    def dependency_names_for(dictionary: Dictionary) -> List[str]:
        dependency_names = {dictionary.parent_name} if dictionary.parent_name else set()
        for member in dictionary.members:
            dependency_names.update(context.dictionary_type_names(member.type))
        dependency_names.discard(dictionary.name)
        return sorted(dependency_names)

    def visit(dictionary: Dictionary) -> None:
        if dictionary.name in emitted:
            return
        if dictionary.name in visiting:
            raise RuntimeError(f"Dictionary '{dictionary.name}' depends on itself")

        visiting.add(dictionary.name)
        for dependency_name in dependency_names_for(dictionary):
            dependency = local_dictionaries.get(dependency_name)
            if dependency is not None:
                visit(dependency)
        visiting.remove(dictionary.name)

        ordered_dictionaries.append(dictionary)
        emitted.add(dictionary.name)

    for dictionary in local_dictionaries.values():
        visit(dictionary)

    return ordered_dictionaries

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import TextIO

from Utils.utils import string_to_cpp_enum_name
from Utils.utils import underlying_type_for_enum
from Utils.webidl_parser import Enumeration


def write_enumeration_definition(out: TextIO, enumeration: Enumeration) -> None:
    out.write(f"enum class {enumeration.name} : {underlying_type_for_enum(len(enumeration.values))} {{\n")
    for value in enumeration.values:
        out.write(f"    {string_to_cpp_enum_name(value)},\n")
    out.write("};\n\n")

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The strings of the values of the enumerations that LibWeb's C++ code uses. The Rust bindings convert IDL values to JS
# values, see rust_to_js_value.py.

from typing import TextIO

from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.utils import string_to_cpp_enum_name
from Utils.webidl_parser import Enumeration


def write_enumeration_to_javascript_value_declaration(
    out: TextIO,
    enumeration: Enumeration,
    includes: GeneratedIncludes,
) -> None:
    includes.add("AK/Utf16String.h")

    out.write(f"Utf16String idl_enum_to_string({enumeration.name});\n\n")


def write_enumeration_to_javascript_value_conversion(out: TextIO, enumeration: Enumeration) -> None:
    out.write(
        f"""// https://webidl.spec.whatwg.org/#idl-enumeration
Utf16String idl_enum_to_string({enumeration.name} value)
{{
    // The result of converting an IDL enumeration type value to a JavaScript value is the String value that represents the same sequence of code units as the enumeration value.
    switch (value) {{
"""
    )

    for value in enumeration.values:
        out.write(f"    case {enumeration.name}::{string_to_cpp_enum_name(value)}:\n")
        out.write(f'        return "{value}"_utf16;\n')

    out.write(
        """    }
    VERIFY_NOT_REACHED();
}

"""
    )

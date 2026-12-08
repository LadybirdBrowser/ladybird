# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.includes import GeneratedIncludes
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface

# The C++ types that the values of the integer types of constants convert to a Number from, see
# https://webidl.spec.whatwg.org/#js-integer-types. A long long or an unsigned long long converts to the closest
# Number.
CONSTANT_CPP_TYPES = {
    "byte": "WebIDL::Byte",
    "octet": "WebIDL::Octet",
    "short": "WebIDL::Short",
    "unsigned short": "WebIDL::UnsignedShort",
    "long": "WebIDL::Long",
    "unsigned long": "WebIDL::UnsignedLong",
    "long long": "double",
    "unsigned long long": "double",
}


def constant_to_javascript_value(idl_type: IDLType, value: str, includes: GeneratedIncludes) -> str:
    """The JS value of a constant, whose type is an integer type."""
    cpp_type = CONSTANT_CPP_TYPES.get(idl_type.name)
    if idl_type.nullable or cpp_type is None:
        raise RuntimeError(f"Unsupported type '{idl_type.name}' of a constant")
    includes.add("LibJS/Runtime/Value.h")
    includes.add("LibWebCommon/WebIDL/Types.h")
    return f"JS::Value(static_cast<{cpp_type}>({value}))"


def define_the_constants(
    out: TextIO,
    context: GenerationContext,
    includes: GeneratedIncludes,
    interface: Interface,
) -> None:
    if not interface.constants:
        return
    includes.add("LibJS/Runtime/PropertyDescriptor.h")
    includes.add("LibJS/Runtime/Realm.h")
    includes.add("LibJS/Runtime/VM.h")
    out.write("\n")

    # 1. For each constant const that is a member of definition:
    for constant in interface.constants:
        out.write(
            f"""    // 1. FIXME: If const is not exposed in realm, then continue.
    // 2. Let value be the result of converting const’s IDL value to a JavaScript value.
    // 3. Let desc be the PropertyDescriptor{{[[Writable]]: false, [[Enumerable]]: true, [[Configurable]]: false, [[Value]]: value}}.
    // 4. Let id be const’s identifier.
    // 5. Perform ! DefinePropertyOrThrow(target, id, desc).
    object.define_direct_property("{constant.name}"_utf16_fly_string, {constant_to_javascript_value(constant.type, constant.value, includes)}, JS::Attribute::Enumerable);
"""
        )

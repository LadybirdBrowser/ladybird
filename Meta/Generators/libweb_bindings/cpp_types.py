# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


def is_numeric_type(type_name: str) -> bool:
    return type_name in (
        "byte",
        "octet",
        "short",
        "unsigned short",
        "long",
        "unsigned long",
        "long long",
        "unsigned long long",
        "float",
        "unrestricted float",
        "double",
        "unrestricted double",
    )


def is_string_type(type_name: str) -> bool:
    return type_name in (
        "CSSOMString",
        "DOMString",
        "USVString",
        "ByteString",
    )

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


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

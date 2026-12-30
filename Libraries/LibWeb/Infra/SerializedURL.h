/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>

namespace Web {

inline Utf16String utf16_string_from_url_ascii(String const& string)
{
    return Utf16String::from_ascii_without_validation(string.bytes());
}

inline Utf16String utf16_string_from_url_ascii(StringView string)
{
    return Utf16String::from_ascii_without_validation(string.bytes());
}

}

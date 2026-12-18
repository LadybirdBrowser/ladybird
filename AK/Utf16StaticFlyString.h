/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16StaticStringEntries.h>

namespace AK::Detail {

// Finds the offset of the data of a static string, at compile time.
consteval u32 utf16_static_string_offset(char const* utf8, size_t utf8_length)
{
    size_t low = 0;
    size_t high = array_size(utf16_static_string_entries);
    while (low < high) {
        auto middle = low + ((high - low) / 2);
        auto const& entry = utf16_static_string_entries[middle];

        int order = 0;
        for (size_t i = 0; order == 0 && i < utf8_length && i < entry.utf8_length; ++i)
            order = static_cast<int>(static_cast<u8>(utf8[i])) - static_cast<int>(static_cast<u8>(entry.utf8[i]));
        if (order == 0)
            order = utf8_length < entry.utf8_length ? -1 : (utf8_length > entry.utf8_length ? 1 : 0);

        if (order == 0)
            return entry.offset;
        if (order < 0)
            high = middle;
        else
            low = middle + 1;
    }

    // The string is not a static string. To make it one, add it to a list that Meta/static-fly-string-sources.txt names.
    VERIFY_NOT_REACHED();
}

}

// A Utf16FlyString that is a constant: it takes no work at runtime to make, to copy or to destroy, and its
// raw_identity() can be a `case` label. The string must fit a short string, or be a static string: one that a list in
// Meta/static-fly-string-sources.txt has. Any other string does not compile.
[[nodiscard]] consteval AK::Utf16FlyString operator""_static_utf16_fly_string(char const* string, size_t length)
{
    if (length <= AK::Detail::MAX_SHORT_STRING_BYTE_COUNT && AK::all_of(string, string + length, AK::is_ascii))
        return AK::Utf16FlyString::from_ascii_short_string_without_validation(string, length);
    return AK::Utf16FlyString::from_static_string_offset(AK::Detail::utf16_static_string_offset(string, length));
}

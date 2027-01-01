/*
 * Copyright (c) 2026, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NumericLimits.h>
#include <AK/Utf16String.h>

namespace JS {

inline size_t saturating_add_external_memory_size(size_t lhs, size_t rhs)
{
    if (rhs > NumericLimits<size_t>::max() - lhs)
        return NumericLimits<size_t>::max();
    return lhs + rhs;
}

inline size_t utf16_string_external_memory_size(Utf16String const& string)
{
    if (!string.has_long_storage())
        return 0;

    auto code_unit_size = string.utf16_view().has_latin1_storage() ? sizeof(u8) : sizeof(char16_t);
    if (string.length_in_code_units() > NumericLimits<size_t>::max() / code_unit_size)
        return NumericLimits<size_t>::max();
    return string.length_in_code_units() * code_unit_size;
}

}

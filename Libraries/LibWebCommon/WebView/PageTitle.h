/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/UnicodeUtils.h>
#include <AK/Utf16String.h>

namespace WebView {

// The most code units of a document's title that a renderer reports, and that the browser shows and stores.
static constexpr size_t MAX_PAGE_TITLE_LENGTH = 4096;

inline Utf16String truncate_page_title(Utf16String const& title)
{
    if (title.length_in_code_units() <= MAX_PAGE_TITLE_LENGTH)
        return title;
    auto length = MAX_PAGE_TITLE_LENGTH;
    if (AK::UnicodeUtils::is_utf16_high_surrogate(title.utf16_view().code_unit_at(length - 1)))
        --length;
    return Utf16String::from_utf16(title.substring_view(0, length));
}

}

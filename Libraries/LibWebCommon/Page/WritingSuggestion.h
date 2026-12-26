/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/Utf16String.h>

namespace Web {

// A predicted continuation of the text around the caret: The text replaces the UTF-16 code units
// [replacement_start, replacement_start + replacement_length) of the text that was sent.
struct WritingSuggestion {
    u32 replacement_start { 0 };
    u32 replacement_length { 0 };
    Utf16String text;
};

}

#include <LibWebCommon/Page/WritingSuggestionCodecs.h>

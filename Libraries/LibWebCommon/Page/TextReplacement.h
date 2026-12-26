/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/Utf16String.h>

namespace Web {

// The text replaces the UTF-16 code units [start, start + length) of the text that was sent.
struct TextReplacement {
    u32 start { 0 };
    u32 length { 0 };
    Utf16String text;
};

}

#include <LibWebCommon/Page/TextReplacementCodecs.h>

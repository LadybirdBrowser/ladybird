/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/File.h>
#include <LibGfx/EmojiPresentation.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/Font/Typeface.h>

inline NonnullRefPtr<Gfx::Font> load_test_font()
{
    auto file = MUST(Core::File::open("test-inputs/fonts/text.ttf"sv, Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    return MUST(Gfx::Typeface::try_load_from_temporary_memory(bytes))->font(12);
}

// The typeface that text in the base font falls back to, or null if no installed font has the code point.
inline RefPtr<Gfx::Typeface> fallback_typeface(u32 code_point, Gfx::Font const& base_font, u16 weight = 400, u8 slope = 0, Gfx::EmojiPresentation presentation = Gfx::EmojiPresentation::Text)
{
    return Gfx::FontDatabase::fallback_typeface(code_point, base_font, { .weight = weight, .slope = slope }, presentation == Gfx::EmojiPresentation::Emoji);
}

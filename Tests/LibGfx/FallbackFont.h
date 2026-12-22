/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibCore/File.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/Typeface.h>
#include <LibGfx/FontCascadeList.h>

inline NonnullRefPtr<Gfx::Font> load_test_font()
{
    auto file = MUST(Core::File::open("test-inputs/fonts/text.ttf"sv, Core::File::OpenMode::Read));
    auto bytes = MUST(file->read_until_eof());
    return MUST(Gfx::Typeface::try_load_from_temporary_memory(bytes))->font(12);
}

// A cascade whose own font has none of the code points that a test asks for, so that the installed fonts answer.
inline NonnullRefPtr<Gfx::FontCascadeList const> make_fallback_cascade(NonnullRefPtr<Gfx::Font> base_font, u16 weight, u8 slope = 0, float point_size = 12, Gfx::ShapeFeatures features = {})
{
    auto builder = Gfx::FontCascadeListBuilder::create();
    builder->add(base_font, { { 0xffff, 0xffff } });
    builder->set_last_resort_font(base_font);
    builder->set_system_fallback_request({ .point_size = point_size, .weight = weight, .width = Gfx::FontWidth::Normal, .slope = slope, .shape_features = move(features) });
    return builder->build();
}

// The installed font that a cascade falls back to, or null if no installed font has the code point.
inline RefPtr<Gfx::Font const> fallback_font(Gfx::FontCascadeList const& cascade, u32 code_point, Gfx::EmojiPresentation presentation = Gfx::EmojiPresentation::Text)
{
    auto const& font = cascade.font_for_code_point(code_point, { .presentation = presentation });
    if (&font == &cascade.first_available_font())
        return nullptr;
    return font;
}

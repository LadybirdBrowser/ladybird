/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/FontSkia.h>
#include <Compositor/OverlayLabel.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Font/FontDatabase.h>
#include <core/SkFont.h>
#include <core/SkFontMetrics.h>
#include <core/SkFontTypes.h>

namespace Compositor {

static RefPtr<Gfx::Font> fallback_font_of_overlay_labels(float font_size_in_points)
{
    static Optional<Utf16FlyString> s_system_sans_serif_family;
    if (!s_system_sans_serif_family.has_value())
        s_system_sans_serif_family = Gfx::FontDatabase::resolve_family("sans-serif"_utf16_fly_string, 400, 0);
    if (s_system_sans_serif_family.has_value()) {
        if (auto font = Gfx::FontDatabase::get(*s_system_sans_serif_family, font_size_in_points, 400, Gfx::FontWidth::Normal, 0))
            return font;
    }
    return Gfx::FontDatabase::get("SerenitySans"_utf16_fly_string, font_size_in_points, 400, Gfx::FontWidth::Normal, 0);
}

void shape_overlay_label(Optional<StringView> font_family, float font_size_in_points, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*))
{
    RefPtr<Gfx::Font> font;
    if (font_family.has_value())
        font = Gfx::FontDatabase::get(Utf16FlyString::from_utf8(*font_family), font_size_in_points, 400, Gfx::FontWidth::Normal, 0);
    if (!font)
        font = fallback_font_of_overlay_labels(font_size_in_points);
    if (!font)
        return;
    auto skia_font = Compositor::skia_font(*font, static_cast<float>(device_pixel_ratio));
    if (!skia_font.has_value())
        return;

    auto glyph_count = skia_font->countText(text.characters_without_null_termination(), text.length(), SkTextEncoding::kUTF8);
    Vector<SkGlyphID> glyphs;
    glyphs.resize(glyph_count);
    skia_font->textToGlyphs(text.characters_without_null_termination(), text.length(), SkTextEncoding::kUTF8, { glyphs.data(), glyphs.size() });
    Vector<float> glyph_x_positions;
    glyph_x_positions.resize(glyph_count);
    skia_font->getXPos({ glyphs.data(), glyphs.size() }, { glyph_x_positions.data(), glyph_x_positions.size() });
    Vector<u32> glyph_ids;
    glyph_ids.ensure_capacity(glyph_count);
    for (auto glyph : glyphs)
        glyph_ids.unchecked_append(glyph);
    SkFontMetrics font_metrics;
    skia_font->getMetrics(&font_metrics);
    RustFFI::FfiOverlayLabel label {
        .font = font.ptr(),
        .glyph_ids = glyph_ids.span(),
        .glyph_x_positions = glyph_x_positions.span(),
        .width = skia_font->measureText(text.characters_without_null_termination(), text.length(), SkTextEncoding::kUTF8),
        .ascent = font_metrics.fAscent,
        .descent = font_metrics.fDescent,
        .font_ascent = font->pixel_metrics().ascent,
    };
    receive(receiver, &label);
}

}

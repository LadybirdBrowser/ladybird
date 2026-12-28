/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/FontSkia.h>
#include <Compositor/OverlayLabel.h>
#include <core/SkFont.h>
#include <core/SkFontMetrics.h>
#include <core/SkFontTypes.h>

namespace Compositor {

void shape_overlay_label(Gfx::FFI::FontFacts const& font, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*))
{
    auto skia_font = Compositor::skia_font(font, static_cast<float>(device_pixel_ratio));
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
        .glyph_ids = glyph_ids.span(),
        .glyph_x_positions = glyph_x_positions.span(),
        .width = skia_font->measureText(text.characters_without_null_termination(), text.length(), SkTextEncoding::kUTF8),
        .ascent = font_metrics.fAscent,
        .descent = font_metrics.fDescent,
    };
    receive(receiver, &label);
}

}

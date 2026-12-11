/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/Vector.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/GlyphMasks.h>
#include <LibGfx/Font/FontRenderingOptions.h>
#include <LibGfx/Forward.h>

namespace Compositor {

enum class FreeTypeMaskFallback : u8 {
    NoFontData,
    FaceNotLoaded,
    GlyphNotLoaded,
    // A run of glyphs in color under a matrix that turns, skews or flips, for which the painter asks no masks.
    ColorGlyphsTransformed,
    Count,
};

struct FreeTypeMaskSettings {
    Gfx::FontHintingStyle hinting_style { Gfx::FontHintingStyle::Normal };
    bool force_autohinting { false };
    // Coverage is adjusted for the fixed text settings of tests, else for the text contrast and gamma of Linux.
    bool for_tests { false };
};

struct FreeTypeLeftOver {
    size_t request_index { 0 };
    FreeTypeMaskFallback reason { FreeTypeMaskFallback::GlyphNotLoaded };
};

ReadonlyBytes freetype_text_coverage(bool for_tests, unsigned color_class);

// Appends the requests that it does not make to `left_over`. The GPU painter calls this on one thread only.
bool make_glyph_masks_with_freetype(Gfx::Font const&, RustFFI::FfiGlyphRun const&, FreeTypeMaskSettings, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<FreeTypeLeftOver>& left_over);

// LCD coverage uses the requested subpixel order. A face of bitmaps only gets masks of one byte per pixel.
bool make_lcd_glyph_masks_with_freetype(Gfx::Font const&, RustFFI::FfiGlyphRun const&, FreeTypeMaskSettings, Gfx::FontSubpixelOrder, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<FreeTypeLeftOver>& left_over);

// Each mask holds the glyph in its own colors as premultiplied BGRA. Only runs under an upright matrix get masks.
void make_color_glyph_masks_with_freetype(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<FreeTypeLeftOver>& left_over);

}

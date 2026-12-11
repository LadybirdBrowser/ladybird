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
#include <LibGfx/Forward.h>

namespace Compositor {

enum class CoreTextMaskFallback : u8 {
    NoFont,
    FaceNotLoaded,
    // A run of glyphs in color under a matrix that turns, skews or flips, for which the painter asks no masks.
    ColorGlyphsTransformed,
    Count,
};

struct CoreTextLeftOver {
    size_t request_index { 0 };
    CoreTextMaskFallback reason { CoreTextMaskFallback::NoFont };
};

bool core_text_smooths_glyphs(u8 font_smoothing);

// Smoothed glyphs use one of 4 classes from the top 2 bits of each channel. Others use the Rust glyph cache's luminance class.
unsigned core_text_color_class(Gfx::Color, bool smooths_glyphs);

// Appends the requests that it does not make to `left_over`. The GPU painter calls this on one thread only.
void make_glyph_masks_with_core_text(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<CoreTextLeftOver>& left_over);

// Each mask holds the glyph in its own colors as premultiplied BGRA. Synthetic bold leaves color glyphs alone, and synthetic oblique skews them.
void make_color_glyph_masks_with_core_text(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<CoreTextLeftOver>& left_over);

}

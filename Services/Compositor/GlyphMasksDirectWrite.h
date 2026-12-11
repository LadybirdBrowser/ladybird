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

enum class DirectWriteMaskFallback : u8 {
    NoFontData,
    FaceNotLoaded,
    GlyphNotRendered,
    // A run of glyphs in color under a matrix that turns, skews or flips, for which the painter asks no masks.
    ColorGlyphsTransformed,
    // A glyph in color that is a bitmap of a CBDT or sbix strike.
    ColorBitmaps,
    Count,
};

struct DirectWriteLeftOver {
    size_t request_index { 0 };
    DirectWriteMaskFallback reason { DirectWriteMaskFallback::GlyphNotRendered };
};

// Appends the requests that it does not make to `left_over`. The GPU painter calls this on one thread only, which keeps the font objects.
void make_glyph_masks_with_direct_write(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<DirectWriteLeftOver>& left_over);

// Each mask holds the glyph in its own colors as premultiplied BGRA. Only runs under an upright matrix get masks.
void make_color_glyph_masks_with_direct_write(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver, Vector<DirectWriteLeftOver>& left_over);

}

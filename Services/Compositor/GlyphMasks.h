/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <LibGfx/Forward.h>

namespace Compositor {

RustFFI::FfiGlyphRunFont describe_glyph_run_font(Gfx::Font const&, RustFFI::FfiGlyphRun const&);

using GlyphMaskReceiver = void (*)(void*, size_t, Gfx::IntRect, ReadonlyBytes);

// A glyph mask larger than this on a side is not made.
constexpr int largest_mask_side = 2048;

// The top 3 bits of each RGB channel, widened to 8 bits, give a Rec. 709 luminance whose top 3 bits match the Rust glyph cache key.
unsigned luminance_class_of(Gfx::Color);

// Dark text gets thinner and light text gets thicker, so that text keeps its weight where it is blended with its background in sRGB.
extern u8 const default_text_coverage[8][256];

RustFFI::FfiTextCoverage canvas_text_coverage(Gfx::Color);

// Each glyph is at a whole pixel plus the quarters of a pixel that the request asks for. Only LCD masks use the paint alpha.
void make_glyph_masks(Gfx::Font const&, RustFFI::FfiGlyphRun const&, Gfx::Color, ReadonlySpan<RustFFI::FfiGlyphMaskRequest>, void* receiver, GlyphMaskReceiver);

}

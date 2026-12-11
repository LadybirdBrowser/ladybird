/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Vector.h>
#include <LibGfx/AffineTransform.h>
#include <LibGfx/Color.h>
#include <LibGfx/Font/FontPalette.h>
#include <LibGfx/Size.h>

#include <ft2build.h>
#include FT_FREETYPE_H

struct hb_font_t;

namespace Compositor {

bool has_colr_glyph(hb_font_t*, u32 glyph_id);

// Writes premultiplied BGRA pixels row by row. The matrix maps y-up font units to y-down pixels. Returns false if the
// glyph exceeds a limit of the painter, and the pixels are not the glyph.
bool paint_color_glyph(FT_Library, hb_font_t*, Gfx::FontPalette const&, u32 glyph_id, Gfx::AffineTransform const&, Gfx::Color foreground, Gfx::IntSize, Vector<u8>& bgra);

}

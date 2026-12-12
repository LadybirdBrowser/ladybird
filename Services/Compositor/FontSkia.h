/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <LibGfx/Forward.h>

class SkFont;
class SkSurfaceProps;

#if defined(USE_FONTCONFIG)
namespace Gfx {

struct FontRenderingOptions;
enum class FontSubpixelOrder;

}
#endif

namespace Compositor {

enum class FontRasterizer {
    // The font manager of the platform: CoreText on macOS, DirectWrite on Windows, and FreeType elsewhere.
    Platform,
    FreeType,
};

// Call this before any text is drawn.
void set_font_rasterizer(FontRasterizer);
FontRasterizer font_rasterizer();

// Keep the font rendering settings used by the test baselines.
void use_test_font_rendering();
bool uses_test_font_rendering();

#if defined(USE_FONTCONFIG)
Gfx::FontRenderingOptions font_rendering_options(Gfx::Font const&, float scale);

bool font_draws_lcd_text(Gfx::Font const&, float scale);
#endif

#if defined(AK_OS_LINUX) && defined(USE_FONTCONFIG)
// The order of the parts of a pixel in surfaces that allow LCD text. None where they draw no LCD text.
Gfx::FontSubpixelOrder lcd_subpixel_order();
#endif

bool font_has_color_glyphs(Gfx::Font const&);

SkSurfaceProps skia_text_surface_properties(u32 flags, bool allows_lcd_text);

// The Skia font that draws the glyphs of a font at a scale. Empty if Skia cannot load the font's typeface; the caller
// then draws nothing.
Optional<SkFont> skia_font(Gfx::Font const&, float scale, bool requests_lcd_text = false);

}

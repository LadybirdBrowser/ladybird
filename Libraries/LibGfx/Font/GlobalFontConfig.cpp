/*
 * Copyright (c) 2025, blukai <init1@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LsanSuppressions.h>
#include <LibGfx/Font/GlobalFontConfig.h>

namespace Gfx::GlobalFontConfig {

void load()
{
    FFI::fontconfig_rust_load();
}

FFI::FontRenderingOptions rendering_options_for_font(FFI::FontFacts const& font, float scale)
{
    FFI::FontRenderingOptions options;
    FFI::fontconfig_rust_rendering_options(&font, scale, &options);
    return options;
}

FFI::FontSubpixelOrder subpixel_order()
{
    return FFI::fontconfig_rust_subpixel_order();
}

}

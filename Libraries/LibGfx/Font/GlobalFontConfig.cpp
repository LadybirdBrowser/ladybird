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

Vector<ByteString> font_directories()
{
    Vector<ByteString> directories;
    FFI::fontconfig_rust_for_each_font_directory(&directories, [](void* directories, ReadonlyBytes path) {
        static_cast<Vector<ByteString>*>(directories)->append(ByteString { path });
    });
    return directories;
}

FFI::FontRenderingOptions rendering_options_for_font(Font const& font, float scale)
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

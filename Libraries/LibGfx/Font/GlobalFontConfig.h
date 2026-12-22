/*
 * Copyright (c) 2025, blukai <init1@protonmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Vector.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/RustFFI.h>

// The configuration of Fontconfig, which libgfx_rust reads for the whole process.
namespace Gfx::GlobalFontConfig {

// Reads the configuration, unless something has asked for it already.
void load();

Vector<ByteString> font_directories();

FFI::FontRenderingOptions rendering_options_for_font(Font const&, float scale);
FFI::FontSubpixelOrder subpixel_order();

}

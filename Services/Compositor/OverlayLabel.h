/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <Compositor/CompositorCoreRustFFI.h>

namespace Compositor {

// Shapes a label of the overlays and lends it to the receiver, which hears nothing where the font can't be drawn.
void shape_overlay_label(Gfx::FFI::FontFacts const&, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*));

}

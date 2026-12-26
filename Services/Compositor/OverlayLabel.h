/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/StringView.h>
#include <Compositor/CompositorCoreRustFFI.h>

namespace Compositor {

// Shapes a label of the overlays and lends it, with its font, to the receiver, which hears nothing where no font draws
// the label.
void shape_overlay_label(Optional<StringView> font_family, float font_size_in_points, double device_pixel_ratio, StringView text, void* receiver, void (*receive)(void*, RustFFI::FfiOverlayLabel const*));

}

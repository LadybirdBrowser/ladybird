/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/DrawnResources.h>

namespace Compositor {

bool DrawnImageFrame::should_force_dark(bool as_fill) const
{
    return registered_image_frame && RustFFI::compositor_force_dark_inverts_image_frame(static_cast<RustFFI::RegisteredImageFrame const*>(registered_image_frame), as_fill);
}

Gfx::FFI::FontFacts const* DrawnResources::font(Compositing::FontResourceId id) const
{
    return RustFFI::compositor_drawn_font(this, id.value());
}

Optional<DrawnImageFrame> DrawnResources::image_frame(Compositing::ImageFrameResourceId id) const
{
    RustFFI::FfiDrawnImageFrame drawn {};
    if (!RustFFI::compositor_drawn_image_frame(this, id.value(), &drawn))
        return {};
    return DrawnImageFrame { drawn.frame, drawn.natural_size, drawn.image_frame };
}

}

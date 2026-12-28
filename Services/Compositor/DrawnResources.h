/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <LibCompositing/DisplayList/DisplayListResourceIds.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>

namespace Compositor {

// An image frame that a painting draws, which outlives the painting.
struct DrawnImageFrame {
    bool should_force_dark(bool as_fill = false) const;

    Gfx::DecodedImageFrame const* frame { nullptr };
    // The size of the image in its own pixels, which display lists name parts of it in. The frame may hold a reduction.
    Gfx::IntSize natural_size;
    // The `RegisteredImageFrame` of compositor_core.
    void const* registered_image_frame { nullptr };
};

// The fonts and the image frames that a painting draws, each under the id that its commands name it by. A pointer to
// them is the `DrawnResources` of compositor_core itself.
class DrawnResources {
    AK_MAKE_NONCOPYABLE(DrawnResources);
    AK_MAKE_NONMOVABLE(DrawnResources);

public:
    DrawnResources() = delete;
    ~DrawnResources() = delete;

    // Null for a font that the painting does not hold.
    Gfx::FFI::FontFacts const* font(Compositing::FontResourceId) const;
    // None for an image without pixels at the time, too.
    Optional<DrawnImageFrame> image_frame(Compositing::ImageFrameResourceId) const;
};

}

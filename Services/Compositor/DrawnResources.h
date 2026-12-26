/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <AK/Vector.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibCompositing/DisplayList/RegisteredTypefaces.h>
#include <LibGfx/Font/Font.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>

namespace Compositor {

// The fonts that a display list, the overlays, a batch of a canvas 2D stream or a staged rasterization draws, each
// under the id that its commands name it by.
class DrawnFonts {
public:
    [[nodiscard]] bool add_described_fonts_made_of_registered_typefaces(ReadonlySpan<Compositing::DisplayListFontDescription>, Compositing::RegisteredTypefaces const&);
    Compositing::FontResourceId add(Gfx::Font const&);

    bool contains(Compositing::FontResourceId id) const { return m_fonts_by_id.contains(id.value()); }
    Gfx::Font const& font(Compositing::FontResourceId id) const { return *m_fonts_by_id.get(id.value()).value(); }

    // Returns the ids of the fonts that were removed.
    Vector<u64> retain_only(ReadonlySpan<u64> font_ids);

private:
    HashMap<u64, NonnullRefPtr<Gfx::Font const>> m_fonts_by_id;
};

// An image frame that a painting draws, which outlives the painting.
struct DrawnImageFrame {
    bool should_force_dark(bool as_fill = false) const;

    Gfx::DecodedImageFrame const* frame { nullptr };
    // The size of the image in its own pixels, which display lists name parts of it in. The frame may hold a reduction.
    Gfx::IntSize natural_size;
    // The `RegisteredImageFrame` of compositor_core.
    void const* registered_image_frame { nullptr };
};

// The image frames that a painting draws, each under the id that its commands name it by. A pointer to them is the
// `DrawnResources` of compositor_core itself.
class DrawnResources {
    AK_MAKE_NONCOPYABLE(DrawnResources);
    AK_MAKE_NONMOVABLE(DrawnResources);

public:
    DrawnResources() = delete;
    ~DrawnResources() = delete;

    // None for an image without pixels at the time, too.
    Optional<DrawnImageFrame> image_frame(Compositing::ImageFrameResourceId) const;
};

}

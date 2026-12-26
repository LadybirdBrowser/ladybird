/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/DrawnResources.h>
#include <LibCompositing/DisplayList/RegisteredTypefaces.h>
#include <LibGfx/Font/Font.h>

namespace Compositor {

bool DrawnFonts::add_described_fonts_made_of_registered_typefaces(ReadonlySpan<Compositing::DisplayListFontDescription> descriptions, Compositing::RegisteredTypefaces const& registered_typefaces)
{
    bool every_typeface_is_registered = true;
    for (auto const& description : descriptions) {
        // NB: Font IDs are immutable. Keep the typeface that Skia's glyph caches were built for.
        if (contains(description.id))
            continue;
        auto font = registered_typefaces.font_described_by(description);
        if (!font) {
            every_typeface_is_registered = false;
            continue;
        }
        m_fonts_by_id.set(description.id.value(), font.release_nonnull());
    }
    return every_typeface_is_registered;
}

Compositing::FontResourceId DrawnFonts::add(Gfx::Font const& font)
{
    auto id = font.id();
    m_fonts_by_id.ensure(id, [&]() -> NonnullRefPtr<Gfx::Font const> { return font; });
    return { id };
}

Vector<u64> DrawnFonts::retain_only(ReadonlySpan<u64> font_ids)
{
    HashTable<u64> retained_ids;
    for (auto id : font_ids)
        retained_ids.set(id);
    Vector<u64> removed_ids;
    m_fonts_by_id.remove_all_matching([&](auto id, auto const&) {
        if (retained_ids.contains(id))
            return false;
        removed_ids.append(id);
        return true;
    });
    return removed_ids;
}

bool DrawnImageFrame::should_force_dark(bool as_fill) const
{
    return registered_image_frame && RustFFI::compositor_force_dark_inverts_image_frame(static_cast<RustFFI::RegisteredImageFrame const*>(registered_image_frame), as_fill);
}

Optional<DrawnImageFrame> DrawnResources::image_frame(Compositing::ImageFrameResourceId id) const
{
    RustFFI::FfiDrawnImageFrame drawn {};
    if (!RustFFI::compositor_drawn_image_frame(this, id.value(), &drawn))
        return {};
    return DrawnImageFrame { drawn.frame, drawn.natural_size, drawn.image_frame };
}

}

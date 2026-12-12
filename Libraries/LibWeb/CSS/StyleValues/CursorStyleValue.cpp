/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "CursorStyleValue.h"
#include <LibGfx/Bitmap.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/ImagePaint.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

namespace Web::CSS {

CursorStyleValue::CursorStyleValue(StyleValueFFI::StyleValueData const* data)
    : StyleValueWithDefaultOperators(Type::Cursor, data)
{
}

Optional<Gfx::ImageCursor> CursorStyleValue::make_image_cursor(Layout::NodeWithStyle const& layout_node, Layout::RustFFI::FfiStyleCursorImage const& image) const
{
    auto const& document = layout_node.document();
    if (!image.is_paintable)
        return {};
    GC::Ptr<HTML::DecodedImageData> decoded_image_data = static_cast<HTML::DecodedImageData*>(image.image_data);

    auto current_color = layout_node.color();
    auto const current_color_scheme = document.page().preferred_color_scheme();

    // Create a bitmap if needed.
    // The cursor size for a given image never changes. It's based either on the image itself, or our default size,
    // neither of which is affected by what layout node it's for.
    if (!m_cached_bitmap.has_value()) {
        // FIXME: Ask the OS for the default size, and how do we determine what cursor sizes the OS allows?
        auto maybe_bitmap = Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { image.width, image.height });
        if (maybe_bitmap.is_error()) {
            dbgln("Failed to create cursor bitmap: {}", maybe_bitmap.error());
            return {};
        }
        auto bitmap = maybe_bitmap.release_value();
        m_cached_bitmap = bitmap->to_shareable_bitmap();
    }

    // Repaint the bitmap if necessary
    if (m_cached_bitmap_color != current_color || m_cached_bitmap_color_scheme != current_color_scheme) {
        m_cached_bitmap_color = current_color;
        m_cached_bitmap_color_scheme = current_color_scheme;

        auto& bitmap = *m_cached_bitmap->bitmap();

        // Paint the cursor into a bitmap.
        // A cursor image is not embedded by any element, so it follows the page's own preference.
        Painting::ImagePaintRequest request {
            .document = document,
            .dest_rect = bitmap.rect().to_type<float>(),
            .image_rendering = ImageRendering::Auto,
            .color_scheme = current_color_scheme,
            .gradient_stop_color_resolution_style = ColorResolutionStyle::for_layout_node(layout_node),
            .accumulated_scale = { 1, 1 },
        };
        Optional<Painting::ImagePaint> image_paint;
        if (decoded_image_data)
            image_paint = decoded_image_data->image_paint(request);
        else if (image.gradient)
            image_paint = Painting::ImagePaint { Painting::ImagePaint::Gradient { StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(static_cast<StyleValueFFI::StyleValueData const*>(image.gradient))) } };
        bool painted = false;
        if (image_paint.has_value()) {
            // The compositor replaces every pixel of the bitmap.
            if (auto* compositor_host = document.page().client().compositor_host())
                painted = Painting::rasterize_image_paint(*compositor_host, *image_paint, request, document.page().client().device_pixels_per_css_pixel(), bitmap);
        }
        if (!painted) {
            // Clear whatever was in the bitmap before, and paint again on the next update.
            memset(bitmap.scanline_u8(0), 0, bitmap.size_in_bytes());
            m_cached_bitmap_color = {};
        }
    }

    // "If the values are unspecified, then the natural hotspot defined inside the image resource itself is used.
    // If both the values are unspecific and the referenced cursor has no defined hotspot, the effect is as if a
    // value of "0 0" were specified."
    // FIXME: Make use of embedded hotspots.
    Gfx::IntPoint hotspot = { 0, 0 };
    if (x() && y()) {
        VERIFY(document.window());

        hotspot = { number_from_style_value(*x(), {}), number_from_style_value(*y(), {}) };
    }

    return Gfx::ImageCursor {
        .bitmap = *m_cached_bitmap,
        .hotspot = hotspot
    };
}

}

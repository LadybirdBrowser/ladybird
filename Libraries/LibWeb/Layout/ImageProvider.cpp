/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/Layout/ImageProvider.h>
#include <LibWeb/Painting/PaintFacts.h>

namespace Web::Layout {

Optional<CSSPixels> ImageProvider::intrinsic_width() const
{
    if (auto const& data = decoded_image_data())
        return data->intrinsic_width();
    return {};
}

Optional<CSSPixels> ImageProvider::intrinsic_height() const
{
    if (auto const& data = decoded_image_data())
        return data->intrinsic_height();
    return {};
}

Optional<CSSPixelFraction> ImageProvider::intrinsic_aspect_ratio() const
{
    if (auto const& data = decoded_image_data())
        return data->intrinsic_aspect_ratio();
    return {};
}

Optional<CSSPixelSize> ImageProvider::intrinsic_size() const
{
    auto width = intrinsic_width();
    auto height = intrinsic_height();
    if (!width.has_value() || !height.has_value())
        return {};

    return CSSPixelSize { *width, *height };
}

Optional<Gfx::DecodedImageFrame> ImageProvider::current_image_frame(Optional<Gfx::IntSize> size) const
{
    if (auto const& data = decoded_image_data())
        return data->current_frame(size.value_or(intrinsic_size().value_or({}).to_type<int>()));
    return {};
}

Optional<Gfx::DecodedImageFrame> ImageProvider::default_image_frame(Optional<Gfx::IntSize> size) const
{
    if (auto const& data = decoded_image_data())
        return data->default_frame(size.value_or(intrinsic_size().value_or({}).to_type<int>()));
    return {};
}

void ImageProvider::decoded_image_data_did_update()
{
    auto const* element = element_showing_image();
    if (!element)
        return;
    auto& mutable_element = const_cast<DOM::Element&>(*element);
    // An SVG image works out its natural size again after it redraws itself or changes color scheme.
    CSS::record_element_replaced_content_input(mutable_element);
    Painting::push_replaced_image_paint_facts(mutable_element, *this);
}

bool ImageProvider::decoded_image_data_may_be_rendered() const
{
    auto const* element = element_showing_image();
    return element && element->has_layout_box();
}

}

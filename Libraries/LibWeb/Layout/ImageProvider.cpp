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

CSS::SizeWithAspectRatio ImageProvider::natural_size() const
{
    if (auto const& data = decoded_image_data())
        return data->natural_size();
    return {};
}

// The size to draw an image at that its caller does not size: its natural size, or nothing where it has none.
static Gfx::IntSize natural_frame_size(CSS::SizeWithAspectRatio const& natural_size)
{
    if (!natural_size.width.has_value() || !natural_size.height.has_value())
        return {};
    return CSSPixelSize { *natural_size.width, *natural_size.height }.to_type<int>();
}

Optional<Gfx::DecodedImageFrame> ImageProvider::current_image_frame(Optional<Gfx::IntSize> size) const
{
    if (auto const& data = decoded_image_data())
        return data->current_frame(size.value_or(natural_frame_size(natural_size())));
    return {};
}

Optional<Gfx::DecodedImageFrame> ImageProvider::default_image_frame(Optional<Gfx::IntSize> size) const
{
    if (auto const& data = decoded_image_data())
        return data->default_frame(size.value_or(natural_frame_size(natural_size())));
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

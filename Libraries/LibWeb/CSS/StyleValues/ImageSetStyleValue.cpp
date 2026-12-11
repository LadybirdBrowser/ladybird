/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/ImageSetStyleValue.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>

namespace Web::CSS {

ImageSetStyleValue::ImageSetStyleValue(StyleValueFFI::StyleValueData const* data)
    : AbstractImageStyleValue(Type::ImageSet, data)
{
}

AbstractImageStyleValue const* ImageSetStyleValue::selected_image() const
{
    if (!m_selected_option_index.has_value())
        return nullptr;
    return options()[*m_selected_option_index].image.ptr();
}

void ImageSetStyleValue::load_any_resources(DOM::Document& document)
{
    auto selection = StyleValueFFI::rust_css_image_set_select_option(rust_style_value_data(), document.page().client().device_pixels_per_css_pixel());
    if (selection.has_option) {
        m_selected_option_index = selection.option_index;
        m_selected_resolution = selection.resolution;
    }
    if (auto const* selected_image = this->selected_image())
        const_cast<AbstractImageStyleValue&>(*selected_image).load_any_resources(document);
}

SizeWithAspectRatio ImageSetStyleValue::natural_size(HTML::DecodedImageData const& decoded_image_data) const
{
    auto scaled_by_selected_resolution = [&](Optional<CSSPixels> length) -> Optional<CSSPixels> {
        if (!length.has_value())
            return {};
        return CSSPixels { length->to_double() / m_selected_resolution };
    };
    auto natural_size = decoded_image_data.natural_size();
    return {
        .width = scaled_by_selected_resolution(natural_size.width),
        .height = scaled_by_selected_resolution(natural_size.height),
        .aspect_ratio = natural_size.aspect_ratio,
    };
}

Optional<Painting::ImagePaint> ImageSetStyleValue::image_paint(Painting::ImagePaintRequest const& request) const
{
    if (auto const* selected_image = this->selected_image())
        return selected_image->image_paint(request);
    return {};
}

bool ImageSetStyleValue::is_paintable(GC::Ptr<HTML::DecodedImageData> decoded_image_data) const
{
    if (auto const* selected_image = this->selected_image())
        return selected_image->is_paintable(decoded_image_data);
    return false;
}

void ImageSetStyleValue::set_style_sheet(StyleSheetState* style_sheet)
{

    // Propagate the style sheet to candidate images whose type() filter does not exclude them. This ensures the
    // candidate images register themselves as pending image resources on the style sheet, so their fetches start when
    // the style sheet is associated with the document, properly delaying the document's load event.
    auto const& options = this->options();
    for (size_t option_index = 0; option_index < options.size(); ++option_index) {
        if (!StyleValueFFI::rust_css_image_set_option_has_supported_type(rust_style_value_data(), option_index))
            continue;
        const_cast<AbstractImageStyleValue&>(*options[option_index].image).set_style_sheet(style_sheet);
    }
}

}

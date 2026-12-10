/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/SerializationMode.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/LegacyFontStyle.h>
#include <LibWeb/HTML/AttributeNames.h>
#include <LibWeb/HTML/HTMLFontElement.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>

namespace Web::Editing {

bool RustEditingHooks::materialized_legacy_font_color(DOM::Node* node, size_t* color)
{
    auto& font = as<HTML::HTMLFontElement>(*node);
    auto color_attribute = font.get_attribute(HTML::AttributeNames::color);
    if (!color_attribute.has_value())
        return false;

    auto materialized_color = *color_attribute;
    if (font.document().in_quirks_mode()) {
        // INTEROP: In quirks mode Blink and WebKit materialize the computed HTML presentation hint. Standards mode
        //          instead feeds the authored attribute token through CSS, where values such as #ff00 have a different
        //          meaning. Preserve that document-mode distinction when replacing legacy markup with inline style.
        auto legacy_color = HTML::parse_legacy_color_value(*color_attribute);
        if (!legacy_color.has_value())
            return false;
        auto css_value = parse_css_value(CSS::Parser::ParsingParams { font.document() }, color_attribute->utf16_view(), CSS::PropertyID::Color);
        if (!css_value || css_value->to_color({}) != legacy_color) {
            // A legacy color value with no name serializes as its sRGB form, so skip the style value detour.
            materialized_color = Utf16String::from_utf8(legacy_color->serialize_a_srgb_value());
        }
    }
    *color = static_cast<size_t>(move(materialized_color).into_raw());
    return true;
}

void materialize_single_run_legacy_font_style(DOM::Node& node, DOM::Node& rendered_style_source)
{
    if (node.child_count() != 1 || !is<HTML::HTMLFontElement>(node.last_child()))
        return;
    auto color = resolved_value(rendered_style_source, CSS::PropertyID::Color);
    if (!color)
        return;
    auto color_string = Utf16String::from_utf8(color->to_string(CSS::SerializationMode::Normal));
    DOM::RustFFI::rust_editing_materialize_single_run_legacy_font_style(&node, color_string.raw_identity());
}

}

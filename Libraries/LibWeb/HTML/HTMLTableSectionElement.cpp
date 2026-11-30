/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleValues/ColorStyleValue.h>
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLTableSectionElement.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>

namespace Web::HTML {

HTMLTableSectionElement::HTMLTableSectionElement(DOM::VtableProbe probe)
    : HTMLElement(probe)
{
}

bool HTMLTableSectionElement::is_presentational_hint(Utf16FlyString const& name) const
{
    if (Base::is_presentational_hint(name))
        return true;

    return first_is_one_of(name,
        HTML::AttributeNames::align,
        HTML::AttributeNames::background,
        HTML::AttributeNames::bgcolor,
        HTML::AttributeNames::height,
        HTML::AttributeNames::valign);
}

void HTMLTableSectionElement::apply_presentational_hints(Vector<CSS::StyleProperty>& properties) const
{
    Base::apply_presentational_hints(properties);
    for_each_attribute([&](Utf16FlyString const& name, Utf16View value) {
        if (name == HTML::AttributeNames::align) {
            if (auto parsed_value = parse_table_child_element_align_value(value))
                properties.append({ .property_id = CSS::PropertyID::TextAlign, .value = parsed_value.release_nonnull() });
        } else if (name == HTML::AttributeNames::background) {
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:encoding-parsing-and-serializing-a-url
            // When a table, thead, tbody, tfoot, tr, td, or th element has a background attribute set to a non-empty
            // value, the new value is expected to be encoding-parsed-and-serialized relative to the element's node
            // document, and if that does not return failure, the user agent is expected to treat the attribute as a
            // presentational hint setting the element's 'background-image' property to the return value.
            if (value.is_empty())
                return;
            if (auto parsed_value = document().encoding_parse_url(value); parsed_value.has_value())
                properties.append({ .property_id = CSS::PropertyID::BackgroundImage, .value = CSS::StyleValueList::create({ CSS::ImageStyleValue::create(*parsed_value) }, CSS::StyleValueList::Separator::Comma) });
        }
        // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:rules-for-parsing-a-legacy-colour-value
        else if (name == HTML::AttributeNames::bgcolor) {
            if (auto color = parse_legacy_color_value(value); color.has_value())
                properties.append({ .property_id = CSS::PropertyID::BackgroundColor, .value = CSS::ColorStyleValue::create_from_color(color.value(), CSS::ColorSyntax::Legacy) });
        } else if (name == HTML::AttributeNames::height) {
            if (auto parsed_value = parse_dimension_value(value))
                properties.append({ .property_id = CSS::PropertyID::Height, .value = parsed_value.release_nonnull() });
        }
        // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
        // AD-HOC: The spec maps only "top", "middle", "bottom", and "baseline". Any value that parses as a
        //         vertical-align value is mapped instead, the same as for rows and cells, for web compatibility.
        else if (name == HTML::AttributeNames::valign) {
            if (auto parsed_value = parse_css_value(CSS::Parser::ParsingParams { document() }, value, CSS::PropertyID::VerticalAlign))
                properties.append({ .property_id = CSS::PropertyID::VerticalAlign, .value = parsed_value.release_nonnull() });
        }
    });
}

}

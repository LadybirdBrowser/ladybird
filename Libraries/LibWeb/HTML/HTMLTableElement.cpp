/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Adam Hodgen <ant1441@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/ColorStyleValue.h>
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLTableCellElement.h>
#include <LibWeb/HTML/HTMLTableElement.h>
#include <LibWeb/HTML/Numbers.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>

namespace Web::HTML {

HTMLTableElement::HTMLTableElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
}

HTMLTableElement::~HTMLTableElement() = default;

static unsigned parse_border(Utf16View value)
{
    return parse_non_negative_integer(value).value_or(0);
}

bool HTMLTableElement::is_presentational_hint(Utf16FlyString const& name) const
{
    if (Base::is_presentational_hint(name))
        return true;

    return first_is_one_of(name,
        HTML::AttributeNames::align,
        HTML::AttributeNames::background,
        HTML::AttributeNames::bgcolor,
        HTML::AttributeNames::border,
        HTML::AttributeNames::bordercolor,
        HTML::AttributeNames::cellpadding,
        HTML::AttributeNames::cellspacing,
        HTML::AttributeNames::height,
        HTML::AttributeNames::width);
}

void HTMLTableElement::apply_presentational_hints(Vector<CSS::StyleProperty>& properties) const
{
    Base::apply_presentational_hints(properties);
    for_each_attribute([&](Utf16FlyString const& name, Utf16View value) {
        if (name == HTML::AttributeNames::width) {
            if (auto parsed_value = parse_nonzero_dimension_value(value))
                properties.append({ .property_id = CSS::PropertyID::Width, .value = parsed_value.release_nonnull() });
            return;
        }
        if (name == HTML::AttributeNames::height) {
            if (auto parsed_value = parse_dimension_value(value))
                properties.append({ .property_id = CSS::PropertyID::Height, .value = parsed_value.release_nonnull() });
            return;
        }
        if (name == HTML::AttributeNames::align) {
            if (value.equals_ignoring_ascii_case(u"center"sv)) {
                properties.append({ .property_id = CSS::PropertyID::MarginLeft, .value = CSS::KeywordStyleValue::create(CSS::Keyword::Auto) });
                properties.append({ .property_id = CSS::PropertyID::MarginRight, .value = CSS::KeywordStyleValue::create(CSS::Keyword::Auto) });
            } else if (auto parsed_value = parse_css_value(CSS::Parser::ParsingParams { document() }, value, CSS::PropertyID::Float)) {
                properties.append({ .property_id = CSS::PropertyID::Float, .value = parsed_value.release_nonnull() });
            }
            return;
        }
        if (name == HTML::AttributeNames::background) {
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:encoding-parsing-and-serializing-a-url
            // When a table, thead, tbody, tfoot, tr, td, or th element has a background attribute set to a non-empty
            // value, the new value is expected to be encoding-parsed-and-serialized relative to the element's node
            // document, and if that does not return failure, the user agent is expected to treat the attribute as a
            // presentational hint setting the element's 'background-image' property to the return value.
            if (value.is_empty())
                return;
            if (auto parsed_value = document().encoding_parse_url(value); parsed_value.has_value())
                properties.append({ .property_id = CSS::PropertyID::BackgroundImage, .value = CSS::StyleValueList::create({ CSS::ImageStyleValue::create(*parsed_value) }, CSS::StyleValueList::Separator::Comma) });
            return;
        }
        if (name == HTML::AttributeNames::bgcolor) {
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:rules-for-parsing-a-legacy-colour-value
            auto color = parse_legacy_color_value(value);
            if (color.has_value())
                properties.append({ .property_id = CSS::PropertyID::BackgroundColor, .value = CSS::ColorStyleValue::create_from_color(color.value(), CSS::ColorSyntax::Legacy) });
            return;
        }
        if (name == HTML::AttributeNames::cellspacing) {
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
            // The table element's cellspacing attribute maps to the pixel length property 'border-spacing' on the element.
            // https://html.spec.whatwg.org/multipage/rendering.html#maps-to-the-pixel-length-property
            // When the text below says that an attribute attribute on an element element maps to the pixel length
            // property (or properties) properties, it means that if element has an attribute attribute set, and parsing
            // that attribute's value using the rules for parsing non-negative integers doesn't generate an error, then
            // the user agent is expected to use the parsed value as a pixel length for a presentational hint for
            // properties.
            if (auto spacing = parse_non_negative_integer(value); spacing.has_value())
                properties.append({ .property_id = CSS::PropertyID::BorderSpacing, .value = CSS::LengthStyleValue::create(CSS::Length::make_px(*spacing)) });
            return;
        }
        if (name == HTML::AttributeNames::border) {
            auto border = parse_border(value);
            if (!border)
                return;
            auto apply_border_style = [&](CSS::PropertyID style_property, CSS::PropertyID width_property) {
                properties.append({ .property_id = style_property, .value = CSS::KeywordStyleValue::create(CSS::Keyword::Outset) });
                properties.append({ .property_id = width_property, .value = CSS::LengthStyleValue::create(CSS::Length::make_px(border)) });
            };
            apply_border_style(CSS::PropertyID::BorderLeftStyle, CSS::PropertyID::BorderLeftWidth);
            apply_border_style(CSS::PropertyID::BorderTopStyle, CSS::PropertyID::BorderTopWidth);
            apply_border_style(CSS::PropertyID::BorderRightStyle, CSS::PropertyID::BorderRightWidth);
            apply_border_style(CSS::PropertyID::BorderBottomStyle, CSS::PropertyID::BorderBottomWidth);
        }
        if (name == HTML::AttributeNames::bordercolor) {
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:attr-table-bordercolor
            // When a table element has a bordercolor attribute, its value is expected to be parsed using the rules for parsing a legacy color value,
            // and if that does not return failure, the user agent is expected to treat the attribute as a presentational hint setting the element's
            // 'border-top-color', 'border-right-color', 'border-bottom-color', and 'border-left-color' properties to the resulting color.
            if (auto parsed_color = parse_legacy_color_value(value); parsed_color.has_value()) {
                auto color_value = CSS::ColorStyleValue::create_from_color(parsed_color.value(), CSS::ColorSyntax::Legacy);
                properties.append({ .property_id = CSS::PropertyID::BorderTopColor, .value = color_value });
                properties.append({ .property_id = CSS::PropertyID::BorderRightColor, .value = color_value });
                properties.append({ .property_id = CSS::PropertyID::BorderBottomColor, .value = color_value });
                properties.append({ .property_id = CSS::PropertyID::BorderLeftColor, .value = color_value });
            }
        }
    });
}

void HTMLTableElement::attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_)
{
    Base::attribute_changed(name, old_value, value, namespace_);

    if (name == HTML::AttributeNames::cellpadding) {
        auto old_cellpadding = m_cellpadding;
        if (value.has_value())
            m_cellpadding = max(0, parse_integer(value.value()).value_or(0));
        else
            m_cellpadding = 1;

        // NOTE: cellpadding is magical, it applies to the cells inside this table, not the table itself.
        //       When it changes, the cells' hints move.
        if (old_cellpadding != m_cellpadding) {
            for_each_in_subtree_of_type<HTMLTableCellElement>([&](auto& cell) {
                CSS::republish_presentational_hints(cell);
                return TraversalDecision::Continue;
            });
        }
        return;
    }
}

unsigned int HTMLTableElement::border() const
{
    return parse_border(attribute(HTML::AttributeNames::border).value_or({}));
}

Optional<u32> HTMLTableElement::cellpadding() const
{
    return m_cellpadding;
}

}

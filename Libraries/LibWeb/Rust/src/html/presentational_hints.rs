/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of the HTML elements whose classes have them in Rust.
//! https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints

use ak::Utf16StringUnits;

use super::microsyntaxes::Dimension;
use super::microsyntaxes::code_units;
use super::microsyntaxes::is_ascii_digit;
use super::microsyntaxes::is_ascii_whitespace;
use super::microsyntaxes::parse_dimension_value;
use super::microsyntaxes::parse_integer;
use super::microsyntaxes::parse_legacy_color_value;
use super::microsyntaxes::parse_non_negative_integer;
use crate::css::css_enums::keyword;
use crate::css::css_string::CssString;
use crate::css::css_string::CssStringList;
use crate::css::parser::color_parser::make_legacy_color;
use crate::css::parser::value_parser::parse_attribute_as_css_value;
use crate::css::property_metadata::property_id;
use crate::css::style_compute::px_length_unit;
use crate::css::style_value::CounterDefinitionsPayload;
use crate::css::style_value::CounterStylePayload;
use crate::css::style_value::RetainedCounterDefinition;
use crate::css::style_value::RetainedCounterDefinitionList;
use crate::css::style_value::RetainedStyleValueData;
use crate::css::style_value::StyleValueBox;
use crate::css::style_value::StyleValueData;
use crate::css::style_value::shared_style_value;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::element::Element;
use crate::dom::element_steps::ElementSteps;
use crate::dom::element_steps::PresentationalHints;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal_ascii;

/// The attributes of `element`, each as its qualified name and its value.
pub(crate) fn attributes(
    element: Element<'_>,
) -> impl Iterator<Item = (Utf16StringUnits<'_>, Utf16StringUnits<'_>)> + '_ {
    element
        .attributes()
        .iter()
        .map(|attribute| (attribute.name().as_string().units(), attribute.value().units()))
}

/// The value of the first attribute of `element` whose qualified name is `name`, which is in ASCII lowercase, as
/// getting an attribute by name finds it.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-name
pub(crate) fn attribute<'a>(element: Element<'a>, name: &str) -> Option<&'a StringField> {
    element
        .attributes()
        .iter()
        .find(|attribute| units_equal_ascii(attribute.name().as_string().units(), name))
        .map(|attribute| attribute.value())
}

pub(crate) fn has_attribute(element: Element<'_>, name: &str) -> bool {
    attribute(element, name).is_some()
}

/// Whether `value` is `ascii` when ASCII letters compare without their case, as AK's equals_ignoring_ascii_case() has
/// it.
pub(crate) fn equals_ignoring_case(value: Utf16StringUnits<'_>, ascii: &str) -> bool {
    let ascii = ascii.as_bytes();
    match value {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.eq_ignore_ascii_case(ascii),
        Utf16StringUnits::Utf16(units) => {
            units.len() == ascii.len()
                && units
                    .iter()
                    .zip(ascii)
                    .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(byte)))
        }
    }
}

/// Whether `element`'s node document is in quirks mode, which the CSS it parses its attributes as depends on.
pub(crate) fn in_quirks_mode(element: Element<'_>) -> bool {
    element.node().document_core().in_quirks_mode()
}

#[inline(never)]
pub(crate) fn keyword_value(keyword: u16) -> StyleValueArc {
    shared_style_value(StyleValueData::Keyword { keyword })
}

#[inline(never)]
fn px_value(value: f64) -> StyleValueArc {
    shared_style_value(StyleValueData::Length {
        value,
        unit: px_length_unit(),
    })
}

#[inline(never)]
fn dimension_value(dimension: Dimension) -> StyleValueArc {
    match dimension {
        Dimension::Length(value) => px_value(value),
        Dimension::Percentage(value) => shared_style_value(StyleValueData::Percentage { value }),
    }
}

#[inline(never)]
fn legacy_color_value(value: Utf16StringUnits<'_>) -> Option<StyleValueArc> {
    let color = parse_legacy_color_value(&code_units(value))?;
    Some(StyleValueArc::new(make_legacy_color(color, None)))
}

#[inline(never)]
fn counter_style_value(name: &str) -> StyleValueArc {
    let name: Vec<u16> = name.encode_utf16().collect();
    StyleValueArc::new(StyleValueData::CounterStyle(StyleValueBox::new(CounterStylePayload {
        is_symbols: false,
        name: CssString::from_utf16(&name),
        symbols_type: 0,
        symbols: CssStringList::from_strings(Vec::new()),
    })))
}

/// The value of a 'counter-reset' or 'counter-set' property that resets or sets the list-item counter.
fn list_item_counter_value(is_reversed: bool, value: Option<i32>) -> StyleValueArc {
    let name: Vec<u16> = "list-item".encode_utf16().collect();
    let value = value.map(|value| shared_style_value(StyleValueData::Integer { value }));
    StyleValueArc::new(StyleValueData::CounterDefinitions(StyleValueBox::new(
        CounterDefinitionsPayload {
            counter_definitions: RetainedCounterDefinitionList::from_vec(vec![RetainedCounterDefinition::new(
                CssString::from_utf16(&name),
                is_reversed,
                RetainedStyleValueData::from_optional_arc(value),
            )]),
        },
    )))
}

#[derive(Clone, Copy)]
enum Case {
    Sensitive,
    Insensitive,
}

/// The keyword that `table` maps `value` to, if it maps it to one.
#[inline(never)]
fn keyword_for(value: Utf16StringUnits<'_>, case: Case, table: &[(&str, u16)]) -> Option<u16> {
    table
        .iter()
        .find(|(candidate, _)| match case {
            Case::Sensitive => units_equal_ascii(value, candidate),
            Case::Insensitive => equals_ignoring_case(value, candidate),
        })
        .map(|&(_, keyword)| keyword)
}

/// Sets `property` to the keyword that `table` maps the value of each attribute named `name` to, in the order of the
/// attributes.
#[inline(never)]
fn keyword_hints(
    element: Element<'_>,
    hints: &mut PresentationalHints,
    name: &str,
    property: u16,
    case: Case,
    table: &[(&str, u16)],
) {
    for (attribute_name, value) in attributes(element) {
        if units_equal_ascii(attribute_name, name)
            && let Some(keyword) = keyword_for(value, case, table)
        {
            hints.set(property, keyword_value(keyword));
        }
    }
}

/// Whether `name` is one of `names`.
fn is_one_of(name: Utf16StringUnits<'_>, names: &[&str]) -> bool {
    names.iter().any(|candidate| units_equal_ascii(name, candidate))
}

pub(crate) const BR: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "clear")),
    presentational_hints: Some(br_presentational_hints),
    ..ElementSteps::NONE
};

fn br_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3
    keyword_hints(
        element,
        hints,
        "clear",
        property_id::CLEAR,
        Case::Insensitive,
        &[
            ("left", keyword::LEFT),
            ("right", keyword::RIGHT),
            ("all", keyword::BOTH),
            ("both", keyword::BOTH),
        ],
    );
}

pub(crate) const DIV: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "align")),
    presentational_hints: Some(div_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#flow-content-3
fn div_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    keyword_hints(
        element,
        hints,
        "align",
        property_id::TEXT_ALIGN,
        Case::Insensitive,
        &[
            ("left", keyword::_WEBKIT_LEFT),
            ("right", keyword::_WEBKIT_RIGHT),
            ("center", keyword::_WEBKIT_CENTER),
            ("justify", keyword::JUSTIFY),
        ],
    );
}

pub(crate) const FONT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_one_of(name, &["color", "face", "size"])),
    presentational_hints: Some(font_presentational_hints),
    ..ElementSteps::NONE
};

fn font_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if units_equal_ascii(name, "color") {
            // https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3:rules-for-parsing-a-legacy-colour-value
            if let Some(color) = legacy_color_value(value) {
                hints.set(property_id::COLOR, color);
            }
        } else if units_equal_ascii(name, "size") {
            // When a font element has a size attribute, the user agent is expected to use the following steps, known as
            // the rules for parsing a legacy font size, to treat the attribute as a presentational hint setting the
            // element's 'font-size' property:
            if let Some(font_size) = parse_legacy_font_size(&code_units(value)) {
                hints.set(property_id::FONT_SIZE, keyword_value(font_size));
            }
        } else if units_equal_ascii(name, "face") {
            // When a font element has a face attribute, the user agent is expected to treat the attribute as a
            // presentational hint setting the element's 'font-family' property to the attribute's value.
            if let Some(font_family) =
                parse_attribute_as_css_value(in_quirks_mode(element), property_id::FONT_FAMILY, &code_units(value))
            {
                hints.set(property_id::FONT_FAMILY, font_family);
            }
        }
    }
}

/// https://html.spec.whatwg.org/multipage/rendering.html#rules-for-parsing-a-legacy-font-size
fn parse_legacy_font_size(input: &[u16]) -> Option<u16> {
    enum Mode {
        RelativePlus,
        RelativeMinus,
        Absolute,
    }

    // 1. Let input be the attribute's value.
    // 2. Let position be a pointer into input, initially pointing at the start of the string.
    let mut position = 0;

    // 3. Skip ASCII whitespace within input given position.
    while input.get(position).is_some_and(|&unit| is_ascii_whitespace(unit)) {
        position += 1;
    }

    // 4. If position is past the end of input, there is no presentational hint. Return.
    let &unit = input.get(position)?;

    // 5. If the character at position is a U+002B PLUS SIGN character (+), then let mode be relative-plus, and advance
    //    position to the next character. Otherwise, if the character at position is a U+002D HYPHEN-MINUS character
    //    (-), then let mode be relative-minus, and advance position to the next character. Otherwise, let mode be
    //    absolute.
    let mode = if unit == u16::from(b'+') {
        position += 1;
        Mode::RelativePlus
    } else if unit == u16::from(b'-') {
        position += 1;
        Mode::RelativeMinus
    } else {
        Mode::Absolute
    };

    // 6. Collect a sequence of code points that are ASCII digits from input given position, and let digits be the
    //    resulting sequence.
    let start = position;
    while input.get(position).is_some_and(|&unit| is_ascii_digit(unit)) {
        position += 1;
    }
    let digits = &input[start..position];

    // 7. If digits is the empty string, there is no presentational hint. Return.
    if digits.is_empty() {
        return None;
    }

    // 8. Interpret digits as a base-ten integer. Let value be the resulting number.
    // NB: As in HTML/HTMLFontElement.cpp, digits that do not fit into an i32 give no presentational hint.
    let mut value: i32 = 0;
    for &digit in digits {
        value = value.checked_mul(10)?.checked_add(i32::from(digit - u16::from(b'0')))?;
    }

    // 9. If mode is relative-plus, then increment value by 3. If mode is relative-minus, then let value be the result
    //    of subtracting value from 3.
    // NB: The increment wraps around, as it does in HTML/HTMLFontElement.cpp.
    match mode {
        Mode::RelativePlus => value = value.wrapping_add(3),
        Mode::RelativeMinus => value = 3 - value,
        Mode::Absolute => {}
    }

    // 10. If value is greater than 7, let it be 7.
    // 11. If value is less than 1, let it be 1.
    let value = value.clamp(1, 7);

    // 12. Set the 'font-size' property to the keyword corresponding to the value of value according to the following
    //     table:
    Some(match value {
        1 => keyword::X_SMALL,
        2 => keyword::SMALL,
        3 => keyword::MEDIUM,
        4 => keyword::LARGE,
        5 => keyword::X_LARGE,
        6 => keyword::XX_LARGE,
        _ => keyword::XXX_LARGE,
    })
}

pub(crate) const HR: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_one_of(name, &["align", "color", "noshade", "width", "size"])),
    presentational_hints: Some(hr_presentational_hints),
    ..ElementSteps::NONE
};

fn hr_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    let has_color_or_noshade = has_attribute(element, "color") || has_attribute(element, "noshade");
    for (name, value) in attributes(element) {
        // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2
        if units_equal_ascii(name, "color") || units_equal_ascii(name, "noshade") {
            for property in [
                property_id::BORDER_TOP_STYLE,
                property_id::BORDER_RIGHT_STYLE,
                property_id::BORDER_BOTTOM_STYLE,
                property_id::BORDER_LEFT_STYLE,
            ] {
                hints.set(property, keyword_value(keyword::SOLID));
            }
        }

        if units_equal_ascii(name, "align") {
            let margins = if equals_ignoring_case(value, "left") {
                Some((px_value(0.0), keyword_value(keyword::AUTO)))
            } else if equals_ignoring_case(value, "right") {
                Some((keyword_value(keyword::AUTO), px_value(0.0)))
            } else if equals_ignoring_case(value, "center") {
                Some((keyword_value(keyword::AUTO), keyword_value(keyword::AUTO)))
            } else {
                None
            };
            if let Some((margin_left, margin_right)) = margins {
                hints.set(property_id::MARGIN_LEFT, margin_left);
                hints.set(property_id::MARGIN_RIGHT, margin_right);
            }
        }

        // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2:attr-hr-color-3
        // When an hr element has a color attribute, its value is expected to be parsed using the rules for parsing a
        // legacy color value, and if that does not return failure, the user agent is expected to treat the attribute
        // as a presentational hint setting the element's 'color' property to the resulting color.
        if units_equal_ascii(name, "color")
            && let Some(color) = legacy_color_value(value)
        {
            hints.set(property_id::COLOR, color);
        }

        // If an hr element has either a color attribute or a noshade attribute, and furthermore also has a size
        // attribute, and parsing that attribute's value using the rules for parsing non-negative integers doesn't
        // generate an error, then the user agent is expected to use the parsed value divided by two as a pixel length
        // for presentational hints for the properties 'border-top-width', 'border-right-width', 'border-bottom-width',
        // and 'border-left-width' on the element.
        if units_equal_ascii(name, "size") && has_color_or_noshade {
            if let Some(size) = parse_non_negative_integer(&code_units(value)) {
                let width = px_value(f64::from(size) / 2.0);
                for property in [
                    property_id::BORDER_TOP_WIDTH,
                    property_id::BORDER_RIGHT_WIDTH,
                    property_id::BORDER_BOTTOM_WIDTH,
                    property_id::BORDER_LEFT_WIDTH,
                ] {
                    hints.set(property, width.clone());
                }
            }
        } else if units_equal_ascii(name, "size") && !has_color_or_noshade {
            // Otherwise, if an hr element has neither a color attribute nor a noshade attribute, but does have a size
            // attribute, and parsing that attribute's value using the rules for parsing non-negative integers doesn't
            // generate an error, then: if the parsed value is one, then the user agent is expected to use the
            // attribute as a presentational hint setting the element's 'border-bottom-width' to 0; otherwise, if the
            // parsed value is greater than one, then the user agent is expected to use the parsed value minus two as
            // a pixel length for presentational hints for the 'height' property on the element.
            if let Some(size) = parse_non_negative_integer(&code_units(value)) {
                if size == 1 {
                    hints.set(property_id::BORDER_BOTTOM_WIDTH, px_value(0.0));
                } else if size > 1 {
                    hints.set(property_id::HEIGHT, px_value(f64::from(size - 2)));
                }
            }
        }

        // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2:maps-to-the-dimension-property
        if units_equal_ascii(name, "width")
            && let Some(width) = parse_dimension_value(&code_units(value))
        {
            hints.set(property_id::WIDTH, dimension_value(width));
        }
    }
}

pub(crate) const HEADING: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "align")),
    presentational_hints: Some(heading_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn heading_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    keyword_hints(
        element,
        hints,
        "align",
        property_id::TEXT_ALIGN,
        Case::Sensitive,
        &[
            ("left", keyword::LEFT),
            ("right", keyword::RIGHT),
            ("center", keyword::CENTER),
            ("justify", keyword::JUSTIFY),
        ],
    );
}

pub(crate) const MARQUEE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_one_of(name, &["bgcolor", "height", "hspace", "vspace", "width"])),
    presentational_hints: Some(marquee_presentational_hints),
    ..ElementSteps::NONE
};

fn marquee_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if units_equal_ascii(name, "bgcolor") {
            // https://html.spec.whatwg.org/multipage/rendering.html#the-marquee-element-2:rules-for-parsing-a-legacy-colour-value
            if let Some(color) = legacy_color_value(value) {
                hints.set(property_id::BACKGROUND_COLOR, color);
            }
            continue;
        }
        // https://html.spec.whatwg.org/multipage/rendering.html#the-marquee-element-2:maps-to-the-dimension-property
        let properties: &[u16] = if units_equal_ascii(name, "height") {
            &[property_id::HEIGHT]
        } else if units_equal_ascii(name, "hspace") {
            &[property_id::MARGIN_LEFT, property_id::MARGIN_RIGHT]
        } else if units_equal_ascii(name, "vspace") {
            &[property_id::MARGIN_TOP, property_id::MARGIN_BOTTOM]
        } else if units_equal_ascii(name, "width") {
            &[property_id::WIDTH]
        } else {
            continue;
        };
        if let Some(dimension) = parse_dimension_value(&code_units(value)) {
            let dimension = dimension_value(dimension);
            for &property in properties {
                hints.set(property, dimension.clone());
            }
        }
    }
}

pub(crate) const LI: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_one_of(name, &["type", "value"])),
    presentational_hints: Some(li_presentational_hints),
    ..ElementSteps::NONE
};

fn li_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#lists
    // "When an li element has a value attribute, and parsing that attribute's value using the rules
    // for parsing integers doesn't generate an error, the user agent is expected to use the parsed
    // value value as a presentational hint for the 'counter-set' property of the form
    // list-item value."
    if let Some(value) = attribute(element, "value").and_then(|value| parse_integer(&code_units(value.units()))) {
        hints.set(property_id::COUNTER_SET, list_item_counter_value(false, Some(value)));
    }

    for (name, value) in attributes(element) {
        if !units_equal_ascii(name, "type") {
            continue;
        }
        let counter_style = [
            ("1", "decimal"),
            ("a", "lower-alpha"),
            ("A", "upper-alpha"),
            ("i", "lower-roman"),
            ("I", "upper-roman"),
        ]
        .into_iter()
        .find(|(candidate, _)| units_equal_ascii(value, candidate));
        if let Some((_, counter_style)) = counter_style {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        } else if equals_ignoring_case(value, "none") {
            hints.set(property_id::LIST_STYLE_TYPE, keyword_value(keyword::NONE));
        } else if let Some(&counter_style) = ["disc", "circle", "square"]
            .iter()
            .find(|counter_style| equals_ignoring_case(value, counter_style))
        {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

pub(crate) const OLIST: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_one_of(name, &["type", "start", "reversed"])),
    presentational_hints: Some(olist_presentational_hints),
    ..ElementSteps::NONE
};

fn olist_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#lists
    // "When an ol element has a start attribute or a reversed attribute, or both, the user agent is
    // expected to use the following steps to treat the attributes as a presentational hint for the
    // 'counter-reset' property:
    // 1. Let value be null.
    // 2. If the element has a start attribute, then set value to the result of parsing the
    //    attribute's value using the rules for parsing integers.
    // 3. If the element has a reversed attribute:
    //    1. If value is an integer, then increment value by 1 and return reversed(list-item) value.
    //    2. Otherwise, return reversed(list-item).
    // 4. Otherwise:
    //    1. If value is an integer, then decrement value by 1 and return list-item value.
    //    2. Otherwise, there is no presentational hint."
    let parsed_start = attribute(element, "start").and_then(|start| parse_integer(&code_units(start.units())));
    if has_attribute(element, "reversed") {
        hints.set(
            property_id::COUNTER_RESET,
            list_item_counter_value(true, parsed_start.map(|start| start.saturating_add(1))),
        );
    } else if let Some(start) = parsed_start {
        hints.set(
            property_id::COUNTER_RESET,
            list_item_counter_value(false, Some(start.saturating_sub(1))),
        );
    }

    for (name, value) in attributes(element) {
        if !units_equal_ascii(name, "type") {
            continue;
        }
        let counter_style = [
            ("1", "decimal"),
            ("a", "lower-alpha"),
            ("A", "upper-alpha"),
            ("i", "lower-roman"),
            ("I", "upper-roman"),
        ]
        .into_iter()
        .find(|(candidate, _)| units_equal_ascii(value, candidate));
        if let Some((_, counter_style)) = counter_style {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

pub(crate) const PARAGRAPH: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "align")),
    presentational_hints: Some(paragraph_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn paragraph_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    keyword_hints(
        element,
        hints,
        "align",
        property_id::TEXT_ALIGN,
        Case::Insensitive,
        &[
            ("left", keyword::LEFT),
            ("right", keyword::RIGHT),
            ("center", keyword::CENTER),
            ("justify", keyword::JUSTIFY),
        ],
    );
}

pub(crate) const PRE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "wrap")),
    presentational_hints: Some(pre_presentational_hints),
    ..ElementSteps::NONE
};

fn pre_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, _) in attributes(element) {
        if units_equal_ascii(name, "wrap") {
            hints.set(property_id::TEXT_WRAP_MODE, keyword_value(keyword::WRAP));
        }
    }
}

pub(crate) const TABLE_CAPTION: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "align")),
    presentational_hints: Some(table_caption_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn table_caption_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    keyword_hints(
        element,
        hints,
        "align",
        property_id::CAPTION_SIDE,
        Case::Sensitive,
        &[("bottom", keyword::BOTTOM)],
    );
}

pub(crate) const TABLE_COL: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "width")),
    presentational_hints: Some(table_col_presentational_hints),
    ..ElementSteps::NONE
};

fn table_col_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:maps-to-the-dimension-property-2
        if units_equal_ascii(name, "width")
            && let Some(width) = parse_dimension_value(&code_units(value))
        {
            hints.set(property_id::WIDTH, dimension_value(width));
        }
    }
}

pub(crate) const TEXT_AREA: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "wrap")),
    presentational_hints: Some(text_area_presentational_hints),
    ..ElementSteps::NONE
};

fn text_area_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-textarea-element-2
    // For historical reasons, if the element has a wrap attribute whose value is an ASCII case-insensitive match
    // for the string "off", then the user agent is expected to treat the attribute as a presentational hint setting
    // the element's 'white-space' property to 'pre'.
    if attribute(element, "wrap").is_some_and(|wrap| equals_ignoring_case(wrap.units(), "off")) {
        let pre = b"pre".map(u16::from);
        let value = parse_attribute_as_css_value(in_quirks_mode(element), property_id::WHITE_SPACE, &pre)
            .expect("pre is a valid white-space value");
        hints.set(property_id::WHITE_SPACE, value);
    }
}

pub(crate) const ULIST: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "type")),
    presentational_hints: Some(ulist_presentational_hints),
    ..ElementSteps::NONE
};

fn ulist_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#lists
    for (name, value) in attributes(element) {
        if !units_equal_ascii(name, "type") {
            continue;
        }
        if equals_ignoring_case(value, "none") {
            hints.set(property_id::LIST_STYLE_TYPE, keyword_value(keyword::NONE));
        } else if let Some(&counter_style) = ["disc", "circle", "square"]
            .iter()
            .find(|counter_style| equals_ignoring_case(value, counter_style))
        {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

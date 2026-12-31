/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of the HTML elements whose classes have them in Rust.
//! https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints

use ak::Utf16StringUnits;

use super::html_image_element::dimension_attribute_source;
use super::microsyntaxes::Dimension;
use super::microsyntaxes::code_units;
use super::microsyntaxes::integer_digits_value;
use super::microsyntaxes::is_ascii_digit;
use super::microsyntaxes::parse_dimension;
use super::microsyntaxes::parse_dimension_value;
use super::microsyntaxes::parse_integer;
use super::microsyntaxes::parse_integer_units;
use super::microsyntaxes::parse_legacy_color_value;
use super::microsyntaxes::parse_non_negative_integer;
use super::microsyntaxes::parse_non_negative_integer_units;
use crate::css::css_enums::keyword;
use crate::css::css_string::CssString;
use crate::css::css_string::CssStringList;
use crate::css::css_tokenizer::TokenizerInput;
use crate::css::parser::color_parser::make_legacy_color;
use crate::css::parser::fonts_parser::parse_font_face_attribute;
use crate::css::parser::value_parser::parse_attribute_as_css_value;
use crate::css::property_metadata::property_id;
use crate::css::style_compute::em_length_unit;
use crate::css::style_compute::px_length_unit;
use crate::css::style_value::CounterDefinitionsPayload;
use crate::css::style_value::CounterStylePayload;
use crate::css::style_value::ImagePayload;
use crate::css::style_value::ImageResourceContext;
use crate::css::style_value::RatioPayload;
use crate::css::style_value::RetainedCounterDefinition;
use crate::css::style_value::RetainedCounterDefinitionList;
use crate::css::style_value::RetainedRequestUrlModifierList;
use crate::css::style_value::RetainedString;
use crate::css::style_value::RetainedStyleValueData;
use crate::css::style_value::RetainedStyleValueDataList;
use crate::css::style_value::StyleValueBox;
use crate::css::style_value::StyleValueData;
use crate::css::style_value::shared_style_value;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::element::Element;
use crate::dom::element_steps::ElementSteps;
use crate::dom::element_steps::PresentationalHints;
use crate::dom::node::Node;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal_ascii;
use crate::stage::MainThread;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

/// The attributes of `element`, each as the raw word of its interned qualified name and its value.
pub(crate) fn attributes(element: Element<'_>) -> impl Iterator<Item = (usize, Utf16StringUnits<'_>)> + '_ {
    element
        .attributes()
        .iter()
        .map(|attribute| (attribute.name().as_string().raw_identity(), attribute.value().units()))
}

/// The attributes of `element`, each as the raw word of its interned qualified name and the field that holds its value.
fn attribute_fields(element: Element<'_>) -> impl Iterator<Item = (usize, &StringField)> + '_ {
    element
        .attributes()
        .iter()
        .map(|attribute| (attribute.name().as_string().raw_identity(), attribute.value()))
}

/// The value of the first attribute of `element` whose qualified name is `name`, the raw word of an interned name in
/// ASCII lowercase, as getting an attribute by name finds it.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-name
pub(crate) fn attribute(element: Element<'_>, name: usize) -> Option<&StringField> {
    element
        .attributes()
        .iter()
        .find(|attribute| attribute.name().as_string().raw_identity() == name)
        .map(|attribute| attribute.value())
}

/// Whether `element` has an attribute whose qualified name is `name`, the raw word of an interned name in ASCII
/// lowercase.
pub(crate) fn has_attribute(element: Element<'_>, name: usize) -> bool {
    attribute(element, name).is_some()
}

/// The value of the attribute of `element` in no namespace whose local name is `local_name`, the raw word of an
/// interned name, as getting an attribute by namespace and local name finds it.
/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
pub(crate) fn attribute_in_no_namespace(element: Element<'_>, local_name: usize) -> Option<&StringField> {
    element
        .attributes()
        .iter()
        .find(|attribute| {
            attribute.name().namespace().is_none() && attribute.name().local_name().raw_identity() == local_name
        })
        .map(|attribute| attribute.value())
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
        symbols: CssStringList::from_vec(Vec::new()),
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

pub(crate) const BR: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("clear")),
    presentational_hints: Some(br_presentational_hints),
    ..ElementSteps::NONE
};

fn br_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3
    for (name, value) in attributes(element) {
        if name != ak::fly_string_raw!("clear") {
            continue;
        }
        if value.eq_ignore_ascii_case("all") {
            hints.set(property_id::CLEAR, keyword_value(keyword::BOTH));
        } else {
            // INTEROP: Chromium and WebKit accept CSS clear values, including logical directions.
            css_value_hint(element, hints, value, property_id::CLEAR);
        }
    }
}

pub(crate) const DIV_OR_PARAGRAPH: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("align")),
    presentational_hints: Some(div_or_paragraph_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#flow-content-3
fn div_or_paragraph_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if name == ak::fly_string_raw!("align") {
            legacy_text_align_hint(element, hints, value);
        }
    }
}

pub(crate) const FONT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("color") | ak::fly_string_raw!("face") | ak::fly_string_raw!("size")
        )
    }),
    presentational_hints: Some(font_presentational_hints),
    ..ElementSteps::NONE
};

fn font_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        match name {
            ak::fly_string_raw!("color") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3:rules-for-parsing-a-legacy-colour-value
                if let Some(color) = legacy_color_value(value) {
                    hints.set(property_id::COLOR, color);
                }
            }
            ak::fly_string_raw!("size") => {
                // When a font element has a size attribute, the user agent is expected to use the following steps,
                // known as the rules for parsing a legacy font size, to treat the attribute as a presentational hint
                // setting the element's 'font-size' property:
                if let Some(font_size) = parse_legacy_font_size(&code_units(value)) {
                    hints.set(property_id::FONT_SIZE, keyword_value(font_size));
                }
            }
            ak::fly_string_raw!("face") => {
                // When a font element has a face attribute, the user agent is expected to treat the attribute as a
                // presentational hint setting the element's 'font-family' property to the attribute's value.
                if let Some(font_family) = parse_font_face_attribute(value.into()) {
                    hints.set(property_id::FONT_FAMILY, font_family);
                }
            }
            _ => {}
        }
    }
}

/// The value that the first presentational hint of the font element `element` for the property `property_id` sets it
/// to, if it has one.
pub(crate) fn font_element_presentational_hint(element: Element<'_>, property_id: u16) -> Option<StyleValueArc> {
    let mut hints = PresentationalHints::default();
    font_presentational_hints(element, &mut hints);
    hints.value_of(property_id).cloned()
}

/// https://html.spec.whatwg.org/multipage/rendering.html#rules-for-parsing-a-legacy-font-size
pub(crate) fn parse_legacy_font_size(input: &[u16]) -> Option<u16> {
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
    // INTEROP: Chromium and WebKit use zero when the digits do not fit in a signed 32-bit integer.
    let mut value = integer_digits_value(digits)
        .and_then(|value| i32::try_from(value).ok())
        .unwrap_or(0);

    // 9. If mode is relative-plus, then increment value by 3. If mode is relative-minus, then let value be the result
    //    of subtracting value from 3.
    match mode {
        Mode::RelativePlus => value = value.saturating_add(3),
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
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("align")
                | ak::fly_string_raw!("color")
                | ak::fly_string_raw!("noshade")
                | ak::fly_string_raw!("width")
                | ak::fly_string_raw!("size")
        )
    }),
    presentational_hints: Some(hr_presentational_hints),
    ..ElementSteps::NONE
};

fn hr_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2
    // INTEROP: Chromium and WebKit apply the legacy color to the borders and background,
    //          independently of the CSS color property. An explicit color takes precedence
    //          over noshade even when the value fails to parse.
    let color = attribute(element, ak::fly_string_raw!("color"));
    if color.is_some() || has_attribute(element, ak::fly_string_raw!("noshade")) {
        for property in BORDER_STYLES {
            hints.set(property, keyword_value(keyword::SOLID));
        }
        let color = match color {
            Some(value) => legacy_color_value(value.units()),
            None => Some(StyleValueArc::new(make_legacy_color([128, 128, 128, 255], None))),
        };
        if let Some(color) = color {
            for property in BORDER_COLORS {
                hints.set(property, color.clone());
            }
            hints.set(property_id::BACKGROUND_COLOR, color);
        }
    }

    for (name, value) in attributes(element) {
        if name == ak::fly_string_raw!("align") {
            let margins = if value.eq_ignore_ascii_case("left") {
                Some((px_value(0.0), keyword_value(keyword::AUTO)))
            } else if value.eq_ignore_ascii_case("right") {
                Some((keyword_value(keyword::AUTO), px_value(0.0)))
            } else if value.eq_ignore_ascii_case("center") {
                Some((keyword_value(keyword::AUTO), keyword_value(keyword::AUTO)))
            } else {
                None
            };
            if let Some((margin_left, margin_right)) = margins {
                hints.set(property_id::MARGIN_LEFT, margin_left);
                hints.set(property_id::MARGIN_RIGHT, margin_right);
            }
        }

        // INTEROP: Chromium and WebKit include both borders in the requested size even
        //          for solid rules. Invalid sizes and sizes below two leave just one border.
        if name == ak::fly_string_raw!("size") {
            let size = parse_integer_units(value).unwrap_or(0);
            if size > 1 {
                hints.set(property_id::HEIGHT, px_value(f64::from(size - 2)));
            } else {
                hints.set(property_id::BORDER_BOTTOM_WIDTH, px_value(0.0));
            }
        }

        // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2:maps-to-the-dimension-property
        if name == ak::fly_string_raw!("width")
            && let Some(width) = parse_dimension_value(&code_units(value))
        {
            hints.set(property_id::WIDTH, dimension_value(width));
        }
    }
}

pub(crate) const HEADING: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("align")),
    presentational_hints: Some(heading_presentational_hints),
    ..ElementSteps::NONE
};

fn heading_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if name != ak::fly_string_raw!("align") {
            continue;
        }
        // INTEROP: Chromium and WebKit treat middle as center and parse other values as text-align.
        if value.eq_ignore_ascii_case("middle") {
            hints.set(property_id::TEXT_ALIGN, keyword_value(keyword::CENTER));
        } else {
            css_value_hint(element, hints, value, property_id::TEXT_ALIGN);
        }
    }
}

pub(crate) const MARQUEE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("bgcolor")
                | ak::fly_string_raw!("height")
                | ak::fly_string_raw!("hspace")
                | ak::fly_string_raw!("vspace")
                | ak::fly_string_raw!("width")
        )
    }),
    presentational_hints: Some(marquee_presentational_hints),
    ..ElementSteps::NONE
};

fn marquee_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if name == ak::fly_string_raw!("bgcolor") {
            // https://html.spec.whatwg.org/multipage/rendering.html#the-marquee-element-2:rules-for-parsing-a-legacy-colour-value
            if let Some(color) = legacy_color_value(value) {
                hints.set(property_id::BACKGROUND_COLOR, color);
            }
            continue;
        }
        // https://html.spec.whatwg.org/multipage/rendering.html#the-marquee-element-2:maps-to-the-dimension-property
        let properties: &[u16] = match name {
            ak::fly_string_raw!("height") => &[property_id::HEIGHT],
            ak::fly_string_raw!("hspace") => &[property_id::MARGIN_LEFT, property_id::MARGIN_RIGHT],
            ak::fly_string_raw!("vspace") => &[property_id::MARGIN_TOP, property_id::MARGIN_BOTTOM],
            ak::fly_string_raw!("width") => &[property_id::WIDTH],
            _ => continue,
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
    is_presentational_hint: Some(|_, name| matches!(name, ak::fly_string_raw!("type") | ak::fly_string_raw!("value"))),
    presentational_hints: Some(li_presentational_hints),
    ..ElementSteps::NONE
};

/// The counter style of a type attribute whose value numbers the items of a list.
fn numbering_of_type(value: Utf16StringUnits<'_>) -> Option<&'static str> {
    [
        ("1", "decimal"),
        ("a", "lower-alpha"),
        ("A", "upper-alpha"),
        ("i", "lower-roman"),
        ("I", "upper-roman"),
    ]
    .into_iter()
    .find_map(|(candidate, counter_style)| units_equal_ascii(value, candidate).then_some(counter_style))
}

fn li_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#lists
    // "When an li element has a value attribute, and parsing that attribute's value using the rules
    // for parsing integers doesn't generate an error, the user agent is expected to use the parsed
    // value value as a presentational hint for the 'counter-set' property of the form
    // list-item value."
    if let Some(value) =
        attribute(element, ak::fly_string_raw!("value")).and_then(|value| parse_integer(&code_units(value.units())))
    {
        hints.set(property_id::COUNTER_SET, list_item_counter_value(false, Some(value)));
    }

    for (name, value) in attributes(element) {
        if name != ak::fly_string_raw!("type") {
            continue;
        }
        if let Some(counter_style) = numbering_of_type(value) {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        } else if value.eq_ignore_ascii_case("none") {
            hints.set(property_id::LIST_STYLE_TYPE, keyword_value(keyword::NONE));
        } else if let Some(&counter_style) = ["disc", "circle", "square"]
            .iter()
            .find(|counter_style| value.eq_ignore_ascii_case(counter_style))
        {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

pub(crate) const OLIST: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("type") | ak::fly_string_raw!("start") | ak::fly_string_raw!("reversed")
        )
    }),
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
    let parsed_start =
        attribute(element, ak::fly_string_raw!("start")).and_then(|start| parse_integer(&code_units(start.units())));
    if has_attribute(element, ak::fly_string_raw!("reversed")) {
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
        if name != ak::fly_string_raw!("type") {
            continue;
        }
        if let Some(counter_style) = numbering_of_type(value) {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

pub(crate) const PRE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("wrap")),
    presentational_hints: Some(pre_presentational_hints),
    ..ElementSteps::NONE
};

fn pre_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, _) in attributes(element) {
        if name == ak::fly_string_raw!("wrap") {
            hints.set(property_id::TEXT_WRAP_MODE, keyword_value(keyword::WRAP));
        }
    }
}

pub(crate) const TABLE_CAPTION: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("align")),
    presentational_hints: Some(table_caption_presentational_hints),
    ..ElementSteps::NONE
};

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn table_caption_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        if name == ak::fly_string_raw!("align") {
            // INTEROP: Chromium and WebKit parse the attribute as a caption-side value.
            css_value_hint(element, hints, value, property_id::CAPTION_SIDE);
        }
    }
}

pub(crate) const TABLE_COL: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("align") | ak::fly_string_raw!("valign") | ak::fly_string_raw!("width")
        )
    }),
    presentational_hints: Some(table_col_presentational_hints),
    ..ElementSteps::NONE
};

fn table_col_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, value) in attributes(element) {
        match name {
            // INTEROP: Chromium and WebKit parse column alignment like row alignment.
            ak::fly_string_raw!("align") => table_child_align_hint(element, hints, value),
            ak::fly_string_raw!("valign") => css_value_hint(element, hints, value, property_id::VERTICAL_ALIGN),
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:maps-to-the-dimension-property-2
            ak::fly_string_raw!("width") => dimension_hint(hints, value, parse_dimension_value, &[property_id::WIDTH]),
            _ => {}
        }
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
    if units_equal_ascii(element.local_name().units(), "colgroup")
        && nearest_table(element.node()).and_then(table_rules) == Some(TableRules::Groups)
    {
        table_rules_line_hints(hints, INLINE_BORDERS);
    }
}

pub(crate) const TEXT_AREA: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("wrap")),
    presentational_hints: Some(text_area_presentational_hints),
    ..ElementSteps::NONE
};

fn text_area_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#the-textarea-element-2
    // For historical reasons, if the element has a wrap attribute whose value is an ASCII case-insensitive match
    // for the string "off", then the user agent is expected to treat the attribute as a presentational hint setting
    // the element's 'white-space' property to 'pre'.
    if attribute(element, ak::fly_string_raw!("wrap")).is_some_and(|wrap| wrap.units().eq_ignore_ascii_case("off")) {
        let pre = b"pre".map(u16::from);
        let value = parse_attribute_as_css_value(in_quirks_mode(element), false, property_id::WHITE_SPACE, &pre)
            .expect("pre is a valid white-space value");
        hints.set(property_id::WHITE_SPACE, value);
    }
}

pub(crate) const ULIST: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| name == ak::fly_string_raw!("type")),
    presentational_hints: Some(ulist_presentational_hints),
    ..ElementSteps::NONE
};

fn ulist_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#lists
    for (name, value) in attributes(element) {
        if name != ak::fly_string_raw!("type") {
            continue;
        }
        if value.eq_ignore_ascii_case("none") {
            hints.set(property_id::LIST_STYLE_TYPE, keyword_value(keyword::NONE));
        } else if let Some(&counter_style) = ["disc", "circle", "square"]
            .iter()
            .find(|counter_style| value.eq_ignore_ascii_case(counter_style))
        {
            hints.set(property_id::LIST_STYLE_TYPE, counter_style_value(counter_style));
        }
    }
}

/// The border width properties of the four sides, in the order top, right, bottom, left.
const BORDER_WIDTHS: [u16; 4] = [
    property_id::BORDER_TOP_WIDTH,
    property_id::BORDER_RIGHT_WIDTH,
    property_id::BORDER_BOTTOM_WIDTH,
    property_id::BORDER_LEFT_WIDTH,
];

/// The border style properties of the four sides, in the order top, right, bottom, left.
const BORDER_STYLES: [u16; 4] = [
    property_id::BORDER_TOP_STYLE,
    property_id::BORDER_RIGHT_STYLE,
    property_id::BORDER_BOTTOM_STYLE,
    property_id::BORDER_LEFT_STYLE,
];

/// The border color properties of the four sides, in the order top, right, bottom, left.
const BORDER_COLORS: [u16; 4] = [
    property_id::BORDER_TOP_COLOR,
    property_id::BORDER_RIGHT_COLOR,
    property_id::BORDER_BOTTOM_COLOR,
    property_id::BORDER_LEFT_COLOR,
];

const VALUE_LIST_SEPARATOR_COMMA: u8 = 1;

/// A list of one image whose URL is `url`, as the value of 'background-image'.
pub(crate) fn image_list_value(url: &ak::Utf16String) -> StyleValueArc {
    let url = match url.as_units() {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            RetainedString::from_text(TokenizerInput::Latin1(units))
        }
        Utf16StringUnits::Utf16(units) => RetainedString::from_text(TokenizerInput::Utf16(units)),
    };
    let image = StyleValueData::Image(StyleValueBox::new(ImagePayload {
        url,
        url_type: 0,
        url_modifiers: RetainedRequestUrlModifierList::from_vec(Vec::new()),
        resource_context: ImageResourceContext {
            base_url: RetainedString::from_ascii(String::new()),
            has_base_url: false,
            has_parent_style_sheet_origin_clean: false,
            parent_style_sheet_origin_clean: false,
            should_absolutize_url_for_computed_value: false,
        },
    }));
    StyleValueArc::new(StyleValueData::ValueList {
        separator: VALUE_LIST_SEPARATOR_COMMA,
        collapsible: true,
        values: RetainedStyleValueDataList::from_retained_values(vec![RetainedStyleValueData::from_owned(image)]),
    })
}

/// The pixel length that the attribute of `element` named `name` maps to, if it has one whose value parses as a
/// non-negative integer.
/// https://html.spec.whatwg.org/multipage/rendering.html#maps-to-the-pixel-length-property
pub(crate) fn pixel_length_value(element: Element<'_>, name: usize) -> Option<StyleValueArc> {
    let value = parse_non_negative_integer(&code_units(attribute(element, name)?.units()))?;
    Some(px_value(f64::from(value)))
}

/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-non-zero-dimension-values
fn parse_nonzero_dimension_value(input: &[u16]) -> Option<Dimension> {
    // 1. Let input be the string being parsed.
    // 2. Let value be the result of parsing input using the rules for parsing dimension values.
    // 3. If value is an error, return an error.
    let value = parse_dimension_value(input)?;

    // 4. If value is zero, return an error.
    if matches!(value, Dimension::Length(0.0) | Dimension::Percentage(0.0)) {
        return None;
    }

    // 5. If value is a percentage, return value as a percentage.
    // 6. Return value as a length.
    Some(value)
}

/// Sets each property of `properties` to the dimension that `value` parses as, with `parse`, if it parses as one.
fn dimension_hint(
    hints: &mut PresentationalHints,
    value: Utf16StringUnits<'_>,
    parse: fn(&[u16]) -> Option<Dimension>,
    properties: &[u16],
) {
    if let Some(dimension) = parse(&code_units(value)) {
        let dimension = dimension_value(dimension);
        for &property in properties {
            hints.set(property, dimension.clone());
        }
    }
}

/// Sets `property` to the color that `value` parses as with the rules for parsing a legacy color value, if it does.
fn legacy_color_hint(hints: &mut PresentationalHints, value: Utf16StringUnits<'_>, property: u16) {
    if let Some(color) = legacy_color_value(value) {
        hints.set(property, color);
    }
}

/// Sets `property` to the value of the property that `value` parses as, if it parses as one.
fn css_value_hint(element: Element<'_>, hints: &mut PresentationalHints, value: Utf16StringUnits<'_>, property: u16) {
    // INTEROP: Chromium and Firefox ignore values requiring substitution in HTML alignment attributes.
    if let Some(parsed) = parse_attribute_as_css_value(in_quirks_mode(element), false, property, &code_units(value))
        && !matches!(parsed.as_ref(), StyleValueData::Unresolved(_))
    {
        hints.set(property, parsed);
    }
}

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2:encoding-parsing-and-serializing-a-url
fn table_background_hint(hints: &mut PresentationalHints, value: &StringField) {
    // When a table, thead, tbody, tfoot, tr, td, or th element has a background attribute set to a non-empty value, the
    // new value is expected to be encoding-parsed-and-serialized relative to the element's node document, and if that
    // does not return failure, the user agent is expected to treat the attribute as a presentational hint setting the
    // element's 'background-image' property to the return value.
    if !value.is_empty() {
        hints.set_encoding_parsed_url_image(property_id::BACKGROUND_IMAGE, value);
    }
}

// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
fn table_child_align_hint(element: Element<'_>, hints: &mut PresentationalHints, value: Utf16StringUnits<'_>) {
    // The thead, tbody, tfoot, tr, td, and th elements, when they have an align attribute whose value is an ASCII
    // case-insensitive match for either the string "center" or the string "middle", are expected to center text within
    // themselves, as if they had their 'text-align' property set to 'center' in a presentational hint, and to align
    // descendants to the center.
    // The thead, tbody, tfoot, tr, td, and th elements, when they have an align attribute whose value is an ASCII
    // case-insensitive match for the string "left", are expected to left-align text within themselves, as if they had
    // their 'text-align' property set to 'left' in a presentational hint, and to align descendants to the left.
    // The thead, tbody, tfoot, tr, td, and th elements, when they have an align attribute whose value is an ASCII
    // case-insensitive match for the string "right", are expected to right-align text within themselves, as if they
    // had their 'text-align' property set to 'right' in a presentational hint, and to align descendants to the right.
    // The thead, tbody, tfoot, tr, td, and th elements, when they have an align attribute whose value is an ASCII
    // case-insensitive match for the string "justify", are expected to full-justify text within themselves, as if they
    // had their 'text-align' property set to 'justify' in a presentational hint, and to align descendants to the left.
    // INTEROP: In tables, absmiddle centers text without centering block descendants.
    if value.eq_ignore_ascii_case("absmiddle") {
        hints.set(property_id::TEXT_ALIGN, keyword_value(keyword::CENTER));
    } else {
        legacy_text_align_hint(element, hints, value);
    }
}

fn legacy_text_align_hint(element: Element<'_>, hints: &mut PresentationalHints, value: Utf16StringUnits<'_>) {
    let keywords = [
        ("center", keyword::_WEBKIT_CENTER),
        ("middle", keyword::_WEBKIT_CENTER),
        ("left", keyword::_WEBKIT_LEFT),
        ("right", keyword::_WEBKIT_RIGHT),
        ("justify", keyword::JUSTIFY),
    ];
    if let Some((_, keyword)) = keywords
        .into_iter()
        .find(|(candidate, _)| value.eq_ignore_ascii_case(candidate))
    {
        hints.set(property_id::TEXT_ALIGN, keyword_value(keyword));
    } else {
        // INTEROP: Chromium and WebKit parse other align values as text-align.
        css_value_hint(element, hints, value, property_id::TEXT_ALIGN);
    }
}

// INTEROP: In all three major browsers the presence of the border attribute
//          implies a one-pixel border if its value does not parse.
fn parse_table_border(value: Utf16StringUnits<'_>) -> u32 {
    parse_non_negative_integer_units(value).unwrap_or(1)
}

/// Which lines the rules attribute of a table draws, where it has one with a known value.
/// https://html.spec.whatwg.org/multipage/rendering.html#tables-2
#[derive(Clone, Copy, PartialEq, Eq)]
enum TableRules {
    None,
    Groups,
    Rows,
    Cols,
    All,
}

fn table_rules(table: Element<'_>) -> Option<TableRules> {
    let rules = attribute(table, ak::fly_string_raw!("rules"))?;
    [
        ("none", TableRules::None),
        ("groups", TableRules::Groups),
        ("rows", TableRules::Rows),
        ("cols", TableRules::Cols),
        ("all", TableRules::All),
    ]
    .into_iter()
    .find_map(|(value, table_rules)| rules.units().eq_ignore_ascii_case(value).then_some(table_rules))
}

fn has_table_border(table: Element<'_>) -> bool {
    attribute(table, ak::fly_string_raw!("border")).is_some_and(|border| parse_table_border(border.units()) != 0)
}

fn nearest_table(node: Node<'_>) -> Option<Element<'_>> {
    let mut ancestor = node.parent();
    while let Some(node) = ancestor {
        if node.class_id() == NodeClassId::HTMLTableElement {
            return node.as_element();
        }
        ancestor = node.parent();
    }
    None
}

/// Whether `node`, a part of a table, takes hints from the rules attribute of the table.
pub(crate) fn has_table_rules_hints(node: Node<'_>) -> bool {
    nearest_table(node).is_some_and(|table| table_rules(table).is_some())
}

const BLOCK_BORDERS: [(u16, u16); 2] = [
    (
        property_id::BORDER_BLOCK_START_STYLE,
        property_id::BORDER_BLOCK_START_WIDTH,
    ),
    (property_id::BORDER_BLOCK_END_STYLE, property_id::BORDER_BLOCK_END_WIDTH),
];
const INLINE_BORDERS: [(u16, u16); 2] = [
    (
        property_id::BORDER_INLINE_START_STYLE,
        property_id::BORDER_INLINE_START_WIDTH,
    ),
    (
        property_id::BORDER_INLINE_END_STYLE,
        property_id::BORDER_INLINE_END_WIDTH,
    ),
];

fn table_rules_line_hints(hints: &mut PresentationalHints, borders: [(u16, u16); 2]) {
    for (style_property, width_property) in borders {
        hints.set(style_property, keyword_value(keyword::SOLID));
        hints.set(width_property, px_value(1.0));
    }
}

fn table_frame_and_rules_hints(table: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
    let styles = [
        property_id::BORDER_TOP_STYLE,
        property_id::BORDER_RIGHT_STYLE,
        property_id::BORDER_BOTTOM_STYLE,
        property_id::BORDER_LEFT_STYLE,
    ];
    if table_rules(table).is_some() {
        hints.set(property_id::BORDER_COLLAPSE, keyword_value(keyword::COLLAPSE));
        if !has_table_border(table) {
            for property in styles {
                hints.set(property, keyword_value(keyword::HIDDEN));
            }
        }
    }

    let Some(frame) = attribute(table, ak::fly_string_raw!("frame")) else {
        return;
    };
    let sides = [
        ("void", [false, false, false, false]),
        ("above", [true, false, false, false]),
        ("below", [false, false, true, false]),
        ("hsides", [true, false, true, false]),
        ("lhs", [false, false, false, true]),
        ("rhs", [false, true, false, false]),
        ("vsides", [false, true, false, true]),
        ("box", [true, true, true, true]),
        ("border", [true, true, true, true]),
    ]
    .into_iter()
    .find_map(|(value, sides)| frame.units().eq_ignore_ascii_case(value).then_some(sides));
    let Some(sides) = sides else {
        return;
    };
    for (property, is_visible) in styles.into_iter().zip(sides) {
        let style = if is_visible { keyword::OUTSET } else { keyword::HIDDEN };
        hints.set(property, keyword_value(style));
    }
    // INTEROP: The specification sets no width, but other engines draw a thin border.
    if !has_table_border(table) {
        for property in BORDER_WIDTHS {
            hints.set(property, px_value(1.0));
        }
    }
}

pub(crate) const TABLE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("align")
                | ak::fly_string_raw!("background")
                | ak::fly_string_raw!("bgcolor")
                | ak::fly_string_raw!("border")
                | ak::fly_string_raw!("bordercolor")
                | ak::fly_string_raw!("cellpadding")
                | ak::fly_string_raw!("cellspacing")
                | ak::fly_string_raw!("frame")
                | ak::fly_string_raw!("height")
                | ak::fly_string_raw!("rules")
                | ak::fly_string_raw!("valign")
                | ak::fly_string_raw!("width")
        )
    }),
    presentational_hints: Some(table_presentational_hints),
    ..ElementSteps::NONE
};

fn table_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, field) in attribute_fields(element) {
        let value = field.units();
        match name {
            ak::fly_string_raw!("width") => {
                dimension_hint(hints, value, parse_nonzero_dimension_value, &[property_id::WIDTH]);
            }
            ak::fly_string_raw!("height") => {
                dimension_hint(hints, value, parse_dimension_value, &[property_id::HEIGHT]);
            }
            ak::fly_string_raw!("align") => {
                if value.eq_ignore_ascii_case("center") {
                    hints.set(property_id::MARGIN_LEFT, keyword_value(keyword::AUTO));
                    hints.set(property_id::MARGIN_RIGHT, keyword_value(keyword::AUTO));
                } else {
                    css_value_hint(element, hints, value, property_id::FLOAT);
                }
            }
            // INTEROP: Chromium and WebKit parse valign on the table itself as vertical-align.
            ak::fly_string_raw!("valign") => {
                css_value_hint(element, hints, value, property_id::VERTICAL_ALIGN);
            }
            ak::fly_string_raw!("background") => {
                table_background_hint(hints, field);
            }
            ak::fly_string_raw!("bgcolor") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:rules-for-parsing-a-legacy-colour-value
                legacy_color_hint(hints, value, property_id::BACKGROUND_COLOR);
            }
            ak::fly_string_raw!("cellspacing") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
                // The table element's cellspacing attribute maps to the pixel length property 'border-spacing' on the
                // element.
                // INTEROP: Chromium and WebKit accept fractional lengths, but
                //          discard percentages and signed values.
                if let Some(Dimension::Length(spacing)) = parse_dimension_value(&code_units(value)) {
                    hints.set(property_id::BORDER_SPACING, px_value(spacing));
                }
            }
            ak::fly_string_raw!("border") => {
                let border = parse_table_border(value);
                if border != 0 {
                    let width = px_value(f64::from(border));
                    for (style_property, width_property) in [
                        (property_id::BORDER_LEFT_STYLE, property_id::BORDER_LEFT_WIDTH),
                        (property_id::BORDER_TOP_STYLE, property_id::BORDER_TOP_WIDTH),
                        (property_id::BORDER_RIGHT_STYLE, property_id::BORDER_RIGHT_WIDTH),
                        (property_id::BORDER_BOTTOM_STYLE, property_id::BORDER_BOTTOM_WIDTH),
                    ] {
                        hints.set(style_property, keyword_value(keyword::OUTSET));
                        hints.set(width_property, width.clone());
                    }
                }
            }
            ak::fly_string_raw!("bordercolor") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:attr-table-bordercolor
                // When a table element has a bordercolor attribute, its value is expected to be parsed using the rules
                // for parsing a legacy color value, and if that does not return failure, the user agent is expected to
                // treat the attribute as a presentational hint setting the element's 'border-top-color',
                // 'border-right-color', 'border-bottom-color', and 'border-left-color' properties to the resulting
                // color.
                if let Some(color) = legacy_color_value(value) {
                    for property in BORDER_COLORS {
                        hints.set(property, color.clone());
                    }
                }
            }
            _ => {}
        }
    }
    table_frame_and_rules_hints(element, hints);
}

/// The steps of thead, tbody and tfoot elements, and of tr elements, which map the same attributes.
pub(crate) const TABLE_SECTION_OR_ROW: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("align")
                | ak::fly_string_raw!("background")
                | ak::fly_string_raw!("bgcolor")
                | ak::fly_string_raw!("height")
                | ak::fly_string_raw!("valign")
        )
    }),
    presentational_hints: Some(table_section_or_row_presentational_hints),
    ..ElementSteps::NONE
};

fn table_section_or_row_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, field) in attribute_fields(element) {
        let value = field.units();
        match name {
            ak::fly_string_raw!("align") => {
                table_child_align_hint(element, hints, value);
            }
            ak::fly_string_raw!("background") => {
                table_background_hint(hints, field);
            }
            ak::fly_string_raw!("bgcolor") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:rules-for-parsing-a-legacy-colour-value
                legacy_color_hint(hints, value, property_id::BACKGROUND_COLOR);
            }
            ak::fly_string_raw!("height") => {
                dimension_hint(hints, value, parse_dimension_value, &[property_id::HEIGHT]);
            }
            ak::fly_string_raw!("valign") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
                // AD-HOC: The spec maps only "top", "middle", "bottom", and "baseline". Any value that parses as a
                //         vertical-align value is mapped instead, the same as for cells, for web compatibility.
                css_value_hint(element, hints, value, property_id::VERTICAL_ALIGN);
            }
            _ => {}
        }
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
    let drawn_by = if element.node().class_id() == NodeClassId::HTMLTableRowElement {
        TableRules::Rows
    } else {
        TableRules::Groups
    };
    if nearest_table(element.node()).and_then(table_rules) == Some(drawn_by) {
        table_rules_line_hints(hints, BLOCK_BORDERS);
    }
}

pub(crate) const TABLE_CELL: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("align")
                | ak::fly_string_raw!("background")
                | ak::fly_string_raw!("bgcolor")
                | ak::fly_string_raw!("height")
                | ak::fly_string_raw!("nowrap")
                | ak::fly_string_raw!("valign")
                | ak::fly_string_raw!("width")
        )
    }),
    presentational_hints: Some(table_cell_presentational_hints),
    ..ElementSteps::NONE
};

fn table_cell_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    for (name, field) in attribute_fields(element) {
        let value = field.units();
        match name {
            ak::fly_string_raw!("bgcolor") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#tables-2:rules-for-parsing-a-legacy-colour-value
                legacy_color_hint(hints, value, property_id::BACKGROUND_COLOR);
            }
            ak::fly_string_raw!("valign") => {
                // AD-HOC: Any value that parses as a vertical-align value is mapped, for web compatibility.
                css_value_hint(element, hints, value, property_id::VERTICAL_ALIGN);
            }
            ak::fly_string_raw!("align") => {
                table_child_align_hint(element, hints, value);
            }
            ak::fly_string_raw!("width") => {
                dimension_hint(hints, value, parse_nonzero_dimension_value, &[property_id::WIDTH]);
            }
            ak::fly_string_raw!("height") => {
                dimension_hint(hints, value, parse_nonzero_dimension_value, &[property_id::HEIGHT]);
            }
            ak::fly_string_raw!("background") => {
                table_background_hint(hints, field);
            }
            ak::fly_string_raw!("nowrap") => {
                hints.set(property_id::TEXT_WRAP_MODE, keyword_value(keyword::NOWRAP));
            }
            _ => {}
        }
    }

    // NB: The cellpadding, border and rules attributes of the table a cell is in, its nearest table ancestor, map to
    //     hints on the cell.
    let Some(table) = nearest_table(element.node()) else {
        return;
    };

    // https://html.spec.whatwg.org/multipage/rendering.html#tables-2
    // The table element's cellpadding attribute maps to the pixel length properties 'padding-top', 'padding-right',
    // 'padding-bottom', and 'padding-left' of any td and th elements that have corresponding cells in the table
    // corresponding to the table element.
    // INTEROP: An empty attribute keeps the default padding. For a nonempty value
    //          other browsers parse an integer and use zero for errors or negative values.
    if let Some(cellpadding) = attribute(table, ak::fly_string_raw!("cellpadding"))
        && !cellpadding.is_empty()
    {
        let padding = parse_integer_units(cellpadding.units()).unwrap_or(0).max(0);
        let padding = px_value(f64::from(padding));
        for property in [
            property_id::PADDING_TOP,
            property_id::PADDING_BOTTOM,
            property_id::PADDING_LEFT,
            property_id::PADDING_RIGHT,
        ] {
            hints.set(property, padding.clone());
        }
    }

    // INTEROP: Like other browsers, a bordered table's cells inherit their border color, which the table's sections
    //          and rows inherit from the table in turn.
    let rules = table_rules(table);
    let style = match rules {
        Some(TableRules::Cols | TableRules::All) => keyword::SOLID,
        // NB: The hinted style, none, is the initial one.
        Some(TableRules::None | TableRules::Groups | TableRules::Rows) => {
            for property in BORDER_WIDTHS {
                hints.set(property, px_value(1.0));
            }
            return;
        }
        None if has_table_border(table) => keyword::INSET,
        None => return,
    };
    if rules == Some(TableRules::Cols) {
        table_rules_line_hints(hints, INLINE_BORDERS);
        for (_, width_property) in BLOCK_BORDERS {
            hints.set(width_property, px_value(1.0));
        }
        for property in BORDER_COLORS {
            hints.set(property, keyword_value(keyword::INHERIT));
        }
        return;
    }
    let width = px_value(1.0);
    for (style_property, width_property, color_property) in [
        (
            property_id::BORDER_LEFT_STYLE,
            property_id::BORDER_LEFT_WIDTH,
            property_id::BORDER_LEFT_COLOR,
        ),
        (
            property_id::BORDER_TOP_STYLE,
            property_id::BORDER_TOP_WIDTH,
            property_id::BORDER_TOP_COLOR,
        ),
        (
            property_id::BORDER_RIGHT_STYLE,
            property_id::BORDER_RIGHT_WIDTH,
            property_id::BORDER_RIGHT_COLOR,
        ),
        (
            property_id::BORDER_BOTTOM_STYLE,
            property_id::BORDER_BOTTOM_WIDTH,
            property_id::BORDER_BOTTOM_COLOR,
        ),
    ] {
        hints.set(style_property, keyword_value(style));
        hints.set(width_property, width.clone());
        hints.set(color_property, keyword_value(keyword::INHERIT));
    }
}

pub(crate) const BODY: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(
            name,
            ak::fly_string_raw!("bgcolor")
                | ak::fly_string_raw!("text")
                | ak::fly_string_raw!("background")
                | ak::fly_string_raw!("marginheight")
                | ak::fly_string_raw!("marginwidth")
                | ak::fly_string_raw!("topmargin")
                | ak::fly_string_raw!("leftmargin")
        )
    }),
    presentational_hints: Some(body_presentational_hints),
    ..ElementSteps::NONE
};

fn body_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    let mut margin_width = None;
    let mut margin_height = None;
    for (name, field) in attribute_fields(element) {
        let value = field.units();
        match name {
            ak::fly_string_raw!("bgcolor") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value
                legacy_color_hint(hints, value, property_id::BACKGROUND_COLOR);
            }
            ak::fly_string_raw!("text") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#the-page:rules-for-parsing-a-legacy-colour-value-2
                legacy_color_hint(hints, value, property_id::COLOR);
            }
            ak::fly_string_raw!("background") => {
                // https://html.spec.whatwg.org/multipage/rendering.html#the-page:attr-background
                // When a body element has a background attribute set to a non-empty value, the new value is expected to
                // be encoding-parsed-and-serialized relative to the element's node document, and if that does not
                // return failure, the user agent is expected to treat the attribute as a presentational hint setting
                // the element's 'background-image' property to the return value.
                if !field.is_empty() {
                    hints.set_encoding_parsed_url_image(property_id::BACKGROUND_IMAGE, field);
                }
            }
            // INTEROP: leftmargin and topmargin set both sides of their axis. Like
            //          Chromium and WebKit, use the last valid attribute on each axis.
            ak::fly_string_raw!("marginwidth") | ak::fly_string_raw!("leftmargin") => {
                margin_width = parse_non_negative_integer_units(value).or(margin_width);
            }
            ak::fly_string_raw!("marginheight") | ak::fly_string_raw!("topmargin") => {
                margin_height = parse_non_negative_integer_units(value).or(margin_height);
            }
            _ => {}
        }
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#the-page
    // If the body element's node document's node navigable is a child navigable, and the container of that navigable
    // is a frame or iframe element, then the container frame element of the body element is that frame or iframe
    // element. Otherwise, there is no container frame element.
    // NB: The default of 8px is the margin of the user agent style sheet.
    // AD-HOC: The container of the navigable is taken as the container frame element, whatever element it is.
    for (margin, container_attribute, properties) in [
        (
            margin_width,
            ak::fly_string_raw!("marginwidth"),
            [property_id::MARGIN_LEFT, property_id::MARGIN_RIGHT],
        ),
        (
            margin_height,
            ak::fly_string_raw!("marginheight"),
            [property_id::MARGIN_TOP, property_id::MARGIN_BOTTOM],
        ),
    ] {
        if let Some(margin) = margin {
            let value = px_value(f64::from(margin));
            for property in properties {
                hints.set(property, value.clone());
            }
        } else {
            for property in properties {
                hints.set_navigable_container_pixel_length(property, container_attribute);
            }
        }
    }
}

// https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images
fn embedded_content_align_hint(hints: &mut PresentationalHints, value: Utf16StringUnits<'_>) {
    // When an embed, iframe, img, or object element, or an input element whose type attribute is in the Image Button
    // state, has an align attribute whose value is an ASCII case-insensitive match for the string "center" or the
    // string "middle", the user agent is expected to act as if the element's 'vertical-align' property was set to a
    // value that aligns the vertical middle of the element with the parent element's baseline.
    let vertical_align = if value.eq_ignore_ascii_case("center") || value.eq_ignore_ascii_case("middle") {
        keyword::_LIBWEB_BASELINE_MIDDLE
    } else if value.eq_ignore_ascii_case("left") {
        // INTEROP: Chromium and WebKit set vertical-align as well as float, so
        //          the alignment still applies when an author overrides float.
        hints.set(property_id::FLOAT, keyword_value(keyword::LEFT));
        keyword::TOP
    } else if value.eq_ignore_ascii_case("right") {
        hints.set(property_id::FLOAT, keyword_value(keyword::RIGHT));
        keyword::TOP
    } else if value.eq_ignore_ascii_case("top") {
        keyword::TOP
    } else if value.eq_ignore_ascii_case("texttop") {
        keyword::TEXT_TOP
    } else if value.eq_ignore_ascii_case("absmiddle") || value.eq_ignore_ascii_case("abscenter") {
        keyword::MIDDLE
    } else if value.eq_ignore_ascii_case("absbottom") {
        keyword::BOTTOM
    } else if value.eq_ignore_ascii_case("bottom") || value.eq_ignore_ascii_case("baseline") {
        keyword::BASELINE
    } else {
        return;
    };
    hints.set(property_id::VERTICAL_ALIGN, keyword_value(vertical_align));
}

// https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images
fn embedded_content_border_hint(hints: &mut PresentationalHints, value: Utf16StringUnits<'_>) {
    // When an img element, object element, or input element with a type attribute in the Image Button state has a
    // border attribute whose value, when parsed using the rules for parsing non-negative integers, is found to be a
    // number greater than zero, the user agent is expected to use the parsed value for eight presentational hints: four
    // setting the parsed value as a pixel length for the element's 'border-top-width', 'border-right-width',
    // 'border-bottom-width', and 'border-left-width' properties, and four setting the element's 'border-top-style',
    // 'border-right-style', 'border-bottom-style', and 'border-left-style' properties to the value 'solid'.
    // INTEROP: All three major engines also apply the solid styles for zero and
    //          invalid values, with zero widths unless CSS overrides them.
    let border = parse_non_negative_integer_units(value).unwrap_or(0);
    let width = px_value(f64::from(border));
    for property in BORDER_WIDTHS {
        hints.set(property, width.clone());
    }
    for property in BORDER_STYLES {
        hints.set(property, keyword_value(keyword::SOLID));
    }
}

/// Appends the hints of the attributes of embedded content that `names`, raw words of interned names, lists, in the
/// order of the attributes.
// https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images:maps-to-the-dimension-property
fn embedded_content_hints(element: Element<'_>, hints: &mut PresentationalHints, names: &[usize]) {
    for (name, value) in attributes(element) {
        if !names.contains(&name) {
            continue;
        }
        match name {
            ak::fly_string_raw!("align") => {
                embedded_content_align_hint(hints, value);
            }
            ak::fly_string_raw!("border") => {
                embedded_content_border_hint(hints, value);
            }
            ak::fly_string_raw!("height") => {
                dimension_hint(hints, value, parse_dimension_value, &[property_id::HEIGHT]);
            }
            ak::fly_string_raw!("hspace") => {
                dimension_hint(
                    hints,
                    value,
                    parse_dimension_value,
                    &[property_id::MARGIN_LEFT, property_id::MARGIN_RIGHT],
                );
            }
            ak::fly_string_raw!("vspace") => {
                dimension_hint(
                    hints,
                    value,
                    parse_dimension_value,
                    &[property_id::MARGIN_TOP, property_id::MARGIN_BOTTOM],
                );
            }
            ak::fly_string_raw!("width") => {
                dimension_hint(hints, value, parse_dimension_value, &[property_id::WIDTH]);
            }
            _ => {}
        }
    }
}

fn is_dimension_attribute(name: usize) -> bool {
    matches!(name, ak::fly_string_raw!("width") | ak::fly_string_raw!("height"))
}

/// Appends the hints of the width and height attributes of `element`, if it is one that supports dimension attributes.
// https://html.spec.whatwg.org/multipage/embedded-content-other.html#dimension-attributes
pub(crate) fn append_dimension_attribute_hints(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    hints: &mut PresentationalHints,
) {
    let class = element.class_id();
    let supports_dimension_attributes = match class {
        // https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attributes
        // https://html.spec.whatwg.org/multipage/media.html#the-video-element:dimension-attributes
        NodeClassId::HTMLImageElement | NodeClassId::HTMLVideoElement | NodeClassId::HTMLIFrameElement => true,
        // https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image):dimension-attributes
        NodeClassId::HTMLInputElement => element.read(main_thread).as_element().is_some_and(is_image_button),
        _ => false,
    };
    if !supports_dimension_attributes {
        return;
    }

    let source = if class == NodeClassId::HTMLImageElement {
        dimension_attribute_source(element)
    } else {
        element
    };
    let source_is_image = source.class_id() == NodeClassId::HTMLImageElement;
    let source = source
        .read(main_thread)
        .as_element()
        .expect("the source of dimension attributes is an element");
    // Appends the hint of an attribute, and returns its value if that is a length.
    let mut append_hint = |name, property| {
        let parsed = parse_dimension(&code_units(attribute(source, name)?.units()))?;
        // INTEROP: Chromium and WebKit ignore a relative length like "2*" as a pixel size on img.
        //          WebKit still uses the numeric part to compute the aspect ratio, as does Firefox.
        if !parsed.has_asterisk_suffix || !source_is_image {
            hints.set(property, dimension_value(parsed.dimension));
        }
        // NB: The ratio uses the parsed number, rather than the clamped layout dimension. Values beyond the numeric
        //     representation's range cannot form a finite ratio hint, but keep their ordinary dimension mapping.
        (matches!(parsed.dimension, Dimension::Length(_)) && parsed.unclamped_value.is_finite())
            .then_some(parsed.unclamped_value)
    };
    let width = append_hint(ak::fly_string_raw!("width"), property_id::WIDTH);
    let height = append_hint(ak::fly_string_raw!("height"), property_id::HEIGHT);

    // The width and height attributes map to the aspect-ratio property (using dimension rules) on img and video
    // elements, and input elements with a type attribute in the Image Button state.
    if class == NodeClassId::HTMLIFrameElement {
        return;
    }
    // https://html.spec.whatwg.org/multipage/rendering.html#map-to-the-aspect-ratio-property-(using-dimension-rules)
    // if element has both attributes w and h, and parsing those attributes' values using the rules for parsing
    // dimension values doesn't generate an error or return a percentage for either,
    let (Some(width), Some(height)) = (width, height) else {
        return;
    };
    // then the user agent is expected to use the parsed dimensions as a presentational hint for the 'aspect-ratio'
    // property of the form auto w / h.
    hints.set(property_id::ASPECT_RATIO, aspect_ratio_value(width, height));
}

const IMAGE_ATTRIBUTES: &[usize] = &[
    ak::fly_string_raw!("align"),
    ak::fly_string_raw!("hspace"),
    ak::fly_string_raw!("vspace"),
    ak::fly_string_raw!("border"),
];

/// NB: append_dimension_attribute_hints() maps the width and height attributes of img elements.
pub(crate) const IMAGE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| IMAGE_ATTRIBUTES.contains(&name) || is_dimension_attribute(name)),
    presentational_hints: Some(|element, hints| embedded_content_hints(element, hints, IMAGE_ATTRIBUTES)),
    ..ElementSteps::NONE
};

/// Whether `input`, an input element, is in the Image Button state, as its type attribute says.
/// https://html.spec.whatwg.org/multipage/input.html#image-button-state-(type=image)
fn is_image_button(input: Element<'_>) -> bool {
    attribute_in_no_namespace(input, ak::fly_string_raw!("type"))
        .is_some_and(|value| value.units().eq_ignore_ascii_case("image"))
}

/// NB: append_dimension_attribute_hints() maps the width and height attributes of input elements.
pub(crate) const INPUT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|element, name| {
        is_image_button(element) && (IMAGE_ATTRIBUTES.contains(&name) || is_dimension_attribute(name))
    }),
    presentational_hints: Some(|element, hints| {
        if is_image_button(element) {
            embedded_content_hints(element, hints, IMAGE_ATTRIBUTES);
        }
    }),
    ..ElementSteps::NONE
};

const EMBED_ATTRIBUTES: &[usize] = &[
    ak::fly_string_raw!("align"),
    ak::fly_string_raw!("height"),
    ak::fly_string_raw!("hspace"),
    ak::fly_string_raw!("vspace"),
    ak::fly_string_raw!("width"),
];

pub(crate) const EMBED: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| EMBED_ATTRIBUTES.contains(&name)),
    presentational_hints: Some(|element, hints| embedded_content_hints(element, hints, EMBED_ATTRIBUTES)),
    ..ElementSteps::NONE
};

const OBJECT_ATTRIBUTES: &[usize] = &[
    ak::fly_string_raw!("align"),
    ak::fly_string_raw!("border"),
    ak::fly_string_raw!("height"),
    ak::fly_string_raw!("hspace"),
    ak::fly_string_raw!("vspace"),
    ak::fly_string_raw!("width"),
];

pub(crate) const OBJECT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| OBJECT_ATTRIBUTES.contains(&name)),
    presentational_hints: Some(|element, hints| embedded_content_hints(element, hints, OBJECT_ATTRIBUTES)),
    ..ElementSteps::NONE
};

/// NB: append_dimension_attribute_hints() maps the width and height attributes of video elements.
pub(crate) const VIDEO: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| is_dimension_attribute(name)),
    ..ElementSteps::NONE
};

/// NB: append_dimension_attribute_hints() maps the width and height attributes of iframe elements.
pub(crate) const IFRAME: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(name, ak::fly_string_raw!("align") | ak::fly_string_raw!("frameborder"))
            || is_dimension_attribute(name)
    }),
    presentational_hints: Some(iframe_presentational_hints),
    ..ElementSteps::NONE
};

fn iframe_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    if let Some(align) = attribute(element, ak::fly_string_raw!("align")) {
        embedded_content_align_hint(hints, align.units());
    }

    // https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images:attr-iframe-frameborder
    // When an iframe element has a frameborder attribute whose value, when parsed using the rules for parsing integers,
    // is zero or an error, the user agent is expected to have presentational hints setting the element's
    // 'border-top-width', 'border-right-width', 'border-bottom-width', and 'border-left-width' properties to zero.
    if let Some(frameborder) = attribute(element, ak::fly_string_raw!("frameborder"))
        && parse_integer(&code_units(frameborder.units())).is_none_or(|frameborder| frameborder == 0)
    {
        let zero = px_value(0.0);
        for property in BORDER_WIDTHS {
            hints.set(property, zero.clone());
        }
    }
}

pub(crate) const CANVAS: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(name, ak::fly_string_raw!("width") | ak::fly_string_raw!("height"))
    }),
    presentational_hints: Some(canvas_presentational_hints),
    ..ElementSteps::NONE
};

fn canvas_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images
    // The width and height attributes map to the aspect-ratio property on canvas elements.
    // https://html.spec.whatwg.org/multipage/rendering.html#map-to-the-aspect-ratio-property
    // if element has both attributes w and h, and parsing those attributes' values using the rules for parsing
    // non-negative integers doesn't generate an error for either
    let dimension =
        |name| attribute(element, name).and_then(|value| parse_non_negative_integer(&code_units(value.units())));
    let (Some(width), Some(height)) = (
        dimension(ak::fly_string_raw!("width")),
        dimension(ak::fly_string_raw!("height")),
    ) else {
        return;
    };
    // then the user agent is expected to use the parsed integers as a presentational hint for the 'aspect-ratio'
    // property of the form auto w / h.
    hints.set(
        property_id::ASPECT_RATIO,
        aspect_ratio_value(f64::from(width), f64::from(height)),
    );
}

const VALUE_LIST_SEPARATOR_SPACE: u8 = 0;

/// The value 'auto width / height' of 'aspect-ratio'.
fn aspect_ratio_value(width: f64, height: f64) -> StyleValueArc {
    let ratio = StyleValueData::Ratio(StyleValueBox::new(RatioPayload {
        numerator: RetainedStyleValueData::from_owned(StyleValueData::Number { value: width }),
        denominator: RetainedStyleValueData::from_owned(StyleValueData::Number { value: height }),
    }));
    StyleValueArc::new(StyleValueData::ValueList {
        separator: VALUE_LIST_SEPARATOR_SPACE,
        collapsible: true,
        values: RetainedStyleValueDataList::from_retained_values(vec![
            RetainedStyleValueData::from_owned(StyleValueData::Keyword { keyword: keyword::AUTO }),
            RetainedStyleValueData::from_owned(ratio),
        ]),
    })
}

/// The height of a row of a list box, in ems.
const LIST_BOX_ROW_HEIGHT_IN_EM: f64 = 1.2;

pub(crate) const SELECT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| {
        matches!(name, ak::fly_string_raw!("size") | ak::fly_string_raw!("multiple"))
    }),
    presentational_hints: Some(select_presentational_hints),
    ..ElementSteps::NONE
};

fn select_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://html.spec.whatwg.org/multipage/form-elements.html#concept-select-size
    // The display size of a select element is the result of applying the rules for parsing non-negative integers to
    // the value of the element's size attribute, if it has one and parsing it is successful. If applying those rules to
    // the attribute's value is not successful, or if the size attribute is absent, then the element's display size is
    // 4 if the element's multiple content attribute is present, and 1 otherwise.
    let multiple = has_attribute(element, ak::fly_string_raw!("multiple"));
    let display_size = attribute(element, ak::fly_string_raw!("size"))
        .and_then(|size| parse_non_negative_integer(&code_units(size.units())))
        .unwrap_or(if multiple { 4 } else { 1 });

    // https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
    // A select element whose multiple attribute is present, or whose display size is greater than 1, is expected to
    // render as a multi-select list box.
    if !multiple && display_size <= 1 {
        return;
    }

    // AD-HOC: A list box is as tall as the number of rows its display size asks for, whatever options it holds. Its
    //         rows are its contents, so size containment keeps that height through its contain-intrinsic-block-size.
    let rows = display_size.max(1);
    hints.set(
        property_id::CONTAIN_INTRINSIC_BLOCK_SIZE,
        shared_style_value(StyleValueData::Length {
            value: f64::from(rows) * LIST_BOX_ROW_HEIGHT_IN_EM,
            unit: em_length_unit(),
        }),
    );
}

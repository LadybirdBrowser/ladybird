/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of MathML elements.
//! https://w3c.github.io/mathml-core/#attributes-common-to-html-and-mathml-elements

use crate::css::css_enums::keyword;
use crate::css::css_string::CssString;
use crate::css::parser::value_parser::parse_attribute_as_css_type;
use crate::css::parser::value_parser::parse_attribute_as_css_value;
use crate::css::property_metadata::property_id;
use crate::css::style_value::FunctionPayload;
use crate::css::style_value::RetainedStyleValueData;
use crate::css::style_value::StyleValueBox;
use crate::css::style_value::StyleValueData;
use crate::css::style_value::shared_style_value;
use crate::css::style_value_arc::StyleValueArc;
use crate::css::value_codes::VALUE_TYPE_COLOR;
use crate::css::value_codes::VALUE_TYPE_LENGTH;
use crate::dom::element::Element;
use crate::dom::element_steps::ClassStepsInLoadedPage;
use crate::dom::element_steps::ElementSteps;
use crate::dom::element_steps::PresentationalHints;
use crate::html::html_or_svg_element;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::integer_digits_value;
use crate::html::microsyntaxes::is_ascii_digit;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attributes;
use crate::html::presentational_hints::in_quirks_mode;
use crate::html::presentational_hints::keyword_value;

fn is_mpadded(element: Element<'_>) -> bool {
    element.local_name().raw_identity() == ak::fly_string_raw!("mpadded")
}

fn mathml_element_is_presentational_hint(element: Element<'_>, name: usize) -> bool {
    match name {
        ak::fly_string_raw!("width") => is_mpadded(element),
        ak::fly_string_raw!("dir")
        | ak::fly_string_raw!("mathcolor")
        | ak::fly_string_raw!("mathbackground")
        | ak::fly_string_raw!("mathsize")
        | ak::fly_string_raw!("displaystyle")
        | ak::fly_string_raw!("scriptlevel") => true,
        _ => false,
    }
}

pub(crate) const MATHML_ELEMENT: ElementSteps = ElementSteps {
    is_presentational_hint: Some(mathml_element_is_presentational_hint),
    presentational_hints: Some(mathml_element_presentational_hints),
    attribute_change_steps: Some(super::attribute_change_steps),
    insertion_steps: Some(html_or_svg_element::insertion_steps),
    in_loaded_page: Some(ClassStepsInLoadedPage::Nothing),
    ..ElementSteps::NONE
};

/// The value of the attribute `name` of `element` as a CSS <length>, where it has one that is valid and not a
/// percentage.
fn length_attribute(element: Element<'_>, name: usize) -> Option<StyleValueArc> {
    let value = attribute(element, name)?;
    parse_attribute_as_css_type(in_quirks_mode(element), VALUE_TYPE_LENGTH, &code_units(value.units()))
}

fn mathml_element_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    // https://w3c.github.io/mathml-core/#inner-box-and-requested-parameters
    // If the width attribute is present, valid and not a percentage then that attribute is used as a presentational
    // hint setting the element's width property to the corresponding value.
    if is_mpadded(element)
        && let Some(width) = length_attribute(element, ak::fly_string_raw!("width"))
    {
        hints.set(property_id::WIDTH, width);
    }
    for (name, value) in attributes(element) {
        if name == ak::fly_string_raw!("dir") {
            // https://w3c.github.io/mathml-core/#attributes-common-to-html-and-mathml-elements
            // The dir attribute, if present, must be an ASCII case-insensitive match to ltr or rtl. In that case, the
            // user agent is expected to treat the attribute as a presentational hint setting the element's direction
            // property to the corresponding value. More precisely, an ASCII case-insensitive match to rtl is mapped to
            // rtl while an ASCII case-insensitive match to ltr is mapped to ltr.
            if value.eq_ignore_ascii_case("ltr") {
                hints.set(property_id::DIRECTION, keyword_value(keyword::LTR));
            } else if value.eq_ignore_ascii_case("rtl") {
                hints.set(property_id::DIRECTION, keyword_value(keyword::RTL));
            }
        } else if name == ak::fly_string_raw!("mathcolor") || name == ak::fly_string_raw!("mathbackground") {
            // https://w3c.github.io/mathml-core/#legacy-mathml-style-attributes
            // The mathcolor and mathbackground attributes, if present, must have a value that is a <color>. In that
            // case, the user agent is expected to treat these attributes as a presentational hint setting the
            // element's color and background-color properties to the corresponding values.
            let property = if name == ak::fly_string_raw!("mathcolor") {
                property_id::COLOR
            } else {
                property_id::BACKGROUND_COLOR
            };
            if let Some(color) =
                parse_attribute_as_css_type(in_quirks_mode(element), VALUE_TYPE_COLOR, &code_units(value))
            {
                hints.set(property, color);
            }
        } else if name == ak::fly_string_raw!("mathsize") {
            // https://w3c.github.io/mathml-core/#dfn-mathsize
            // The mathsize attribute, if present, must have a value that is a valid <length-percentage>.
            // In that case, the user agent is expected to treat the attribute as a presentational hint setting the
            // element's font-size property to the corresponding value.
            // NB: We parse the value as a font size, then filter out non LengthPercentage values, to ensure negative
            //     LengthPercentage values are rejected.
            if let Some(font_size) = parse_attribute_as_css_value(
                in_quirks_mode(element),
                false,
                property_id::FONT_SIZE,
                &code_units(value),
            ) && matches!(
                *font_size,
                StyleValueData::Length { .. } | StyleValueData::Percentage { .. } | StyleValueData::Calculated(_)
            ) {
                hints.set(property_id::FONT_SIZE, font_size);
            }
        } else if name == ak::fly_string_raw!("displaystyle") {
            // https://w3c.github.io/mathml-core/#dfn-displaystyle
            // The displaystyle attribute, if present, must have a value that is a boolean. In that case, the user agent
            // is expected to treat the attribute as a presentational hint setting the element's math-style property to
            // the corresponding value. More precisely, an ASCII case-insensitive match to true is mapped to normal while
            // an ASCII case-insensitive match to false is mapped to compact.
            if value.eq_ignore_ascii_case("true") {
                hints.set(property_id::MATH_STYLE, keyword_value(keyword::NORMAL));
            } else if value.eq_ignore_ascii_case("false") {
                hints.set(property_id::MATH_STYLE, keyword_value(keyword::COMPACT));
            }
        } else if name == ak::fly_string_raw!("scriptlevel") {
            // https://w3c.github.io/mathml-core/#dfn-scriptlevel
            // The scriptlevel attribute, if present, must have value +<U>, -<U> or <U> where <U> is an unsigned-integer.
            // In that case the user agent is expected to treat the scriptlevel attribute as a presentational hint
            // setting the element's math-depth property to the corresponding value. More precisely, +<U>, -<U> and <U>
            // are respectively mapped to add(<U>) add(<-U>) and <U>.
            if let Some(math_depth) = script_level_value(&code_units(value)) {
                hints.set(property_id::MATH_DEPTH, math_depth);
            }
        }
    }
}

fn script_level_value(value: &[u16]) -> Option<StyleValueArc> {
    // NB: The whole value has to be an optional sign followed by ASCII digits.
    let is_signed = value
        .first()
        .is_some_and(|&unit| unit == u16::from(b'+') || unit == u16::from(b'-'));
    let digits = if is_signed { &value[1..] } else { value };
    if digits.is_empty() || !digits.iter().all(|&unit| is_ascii_digit(unit)) {
        return None;
    }
    let integer = shared_style_value(StyleValueData::Integer {
        value: i32::try_from(integer_digits_value(value)?).ok()?,
    });
    if !is_signed {
        return Some(integer);
    }
    let name: Vec<u16> = "add".encode_utf16().collect();
    Some(StyleValueArc::new(StyleValueData::Function(StyleValueBox::new(
        FunctionPayload {
            name: CssString::from_utf16(&name),
            value: RetainedStyleValueData::from_arc(integer),
        },
    ))))
}

pub(crate) const MI: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|element, name| {
        mathml_element_is_presentational_hint(element, name) || name == ak::fly_string_raw!("mathvariant")
    }),
    presentational_hints: Some(mi_presentational_hints),
    ..MATHML_ELEMENT
};

fn mi_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    mathml_element_presentational_hints(element, hints);
    // https://w3c.github.io/mathml-core/#dfn-mathvariant
    // The mathvariant attribute, if present, must be an ASCII case-insensitive match of normal. In that case, the user
    // agent is expected to treat the attribute as a presentational hint setting the element's text-transform property
    // to none. Otherwise it has no effects.
    if attribute(element, ak::fly_string_raw!("mathvariant"))
        .is_some_and(|mathvariant| mathvariant.units().eq_ignore_ascii_case("normal"))
    {
        hints.set(property_id::TEXT_TRANSFORM, keyword_value(keyword::NONE));
    }
}

pub(crate) const MSPACE: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|element, name| {
        mathml_element_is_presentational_hint(element, name)
            || matches!(
                name,
                ak::fly_string_raw!("width") | ak::fly_string_raw!("height") | ak::fly_string_raw!("depth")
            )
    }),
    presentational_hints: Some(mspace_presentational_hints),
    ..MATHML_ELEMENT
};

fn mspace_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    mathml_element_presentational_hints(element, hints);
    // https://w3c.github.io/mathml-core/#attribute-mspace-width
    // The width, height, depth, if present, must have a value that is a valid <length-percentage>.

    // If the width attribute is present, valid and not a percentage then that attribute is used as a presentational
    // hint setting the element's width property to the corresponding value.
    if let Some(width) = length_attribute(element, ak::fly_string_raw!("width")) {
        hints.set(property_id::WIDTH, width);
    }

    // https://w3c.github.io/mathml-core/#attribute-mspace-height
    // If the height attribute is absent, invalid or a percentage then the requested line-ascent is 0. Otherwise the
    // requested line-ascent is the resolved value of the height attribute, clamping negative values to 0.
    // NB: The requested line-ascent is applied by the layout of the box.
    let height = length_attribute(element, ak::fly_string_raw!("height"));

    // If both the height and depth attributes are present, valid and not a percentage then they are used as a
    // presentational hint setting the element's height property to the concatenation of the
    // strings "calc(", the height attribute value, " + ", the depth attribute value, and ")". If only one of these
    // attributes is present, valid and not a percentage then it is treated as a presentational hint setting the
    // element's height property to the corresponding value.
    let depth = length_attribute(element, ak::fly_string_raw!("depth"));

    match (height, depth) {
        (Some(_), Some(_)) => {
            let (Some(height), Some(depth)) = (
                attribute(element, ak::fly_string_raw!("height")),
                attribute(element, ak::fly_string_raw!("depth")),
            ) else {
                unreachable!("both attributes were parsed");
            };
            let mut sum: Vec<u16> = "calc(".encode_utf16().collect();
            sum.extend_from_slice(&code_units(height.units()));
            sum.extend(" + ".encode_utf16());
            sum.extend_from_slice(&code_units(depth.units()));
            sum.extend(")".encode_utf16());
            if let Some(height) = parse_attribute_as_css_type(in_quirks_mode(element), VALUE_TYPE_LENGTH, &sum) {
                hints.set(property_id::HEIGHT, height);
            }
        }
        (Some(height), None) => hints.set(property_id::HEIGHT, height),
        (None, Some(depth)) => hints.set(property_id::HEIGHT, depth),
        (None, None) => {}
    }
}

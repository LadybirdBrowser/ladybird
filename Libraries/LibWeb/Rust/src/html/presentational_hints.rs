/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The presentational hints of the HTML elements whose classes have them in Rust.
//! https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints

use ak::Utf16StringUnits;

use crate::css::css_enums::keyword;
use crate::css::property_metadata::property_id;
use crate::css::style_value::StyleValueData;
use crate::css::style_value::shared_style_value;
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::element::Element;
use crate::dom::element_steps::ElementSteps;
use crate::dom::element_steps::PresentationalHints;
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

#[inline(never)]
pub(crate) fn keyword_value(keyword: u16) -> StyleValueArc {
    shared_style_value(StyleValueData::Keyword { keyword })
}

/// The keyword that `table` maps `value` to, if it maps it to one.
#[inline(never)]
fn keyword_for(value: Utf16StringUnits<'_>, table: &[(&str, u16)]) -> Option<u16> {
    table
        .iter()
        .find(|(candidate, _)| equals_ignoring_case(value, candidate))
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
    table: &[(&str, u16)],
) {
    for (attribute_name, value) in attributes(element) {
        if units_equal_ascii(attribute_name, name)
            && let Some(keyword) = keyword_for(value, table)
        {
            hints.set(property, keyword_value(keyword));
        }
    }
}

pub(crate) const DIV: ElementSteps = ElementSteps {
    is_presentational_hint: Some(|_, name| units_equal_ascii(name, "align")),
    presentational_hints: Some(div_presentational_hints),
};

// https://html.spec.whatwg.org/multipage/rendering.html#flow-content-3
fn div_presentational_hints(element: Element<'_>, hints: &mut PresentationalHints) {
    keyword_hints(
        element,
        hints,
        "align",
        property_id::TEXT_ALIGN,
        &[
            ("left", keyword::_WEBKIT_LEFT),
            ("right", keyword::_WEBKIT_RIGHT),
            ("center", keyword::_WEBKIT_CENTER),
            ("justify", keyword::JUSTIFY),
        ],
    );
}

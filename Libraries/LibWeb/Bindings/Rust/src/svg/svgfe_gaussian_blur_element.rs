/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEGaussianBlurElement that are implemented in Rust,
//! https://drafts.csswg.org/filter-effects-1/#InterfaceSVGFEGaussianBlurElement

use std::fmt::Write;
use std::sync::LazyLock;

use ak::{Utf16FlyString, Utf16String};
use libweb_rust::dom::attributes::element_set_attribute_value;

use crate::ak_format::{AsciiBuffer, write_ak_formatted};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::{SVGAnimatedNumber, ValueRepresented};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the edgeMode attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-fegaussianblur-edgemode
static EDGE_MODE_KEYWORDS: [Keyword; 3] = [
    Keyword::new("duplicate", 1),
    Keyword::new("wrap", 2),
    Keyword::new("none", 3),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-stddeviationx
pub(crate) fn std_deviation_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "stdDeviation",
        0.0,
        Some(ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-stddeviationy
pub(crate) fn std_deviation_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "stdDeviation",
        0.0,
        Some(ValueRepresented::Second),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-edgemode
pub(crate) fn edge_mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "edgeMode",
        &EDGE_MODE_KEYWORDS,
        3,
    ))
}

/// Sets the stdDeviation attribute of the element to the two numbers, as the setStdDeviation() methods of
/// feGaussianBlur and feDropShadow do.
pub(crate) fn set_std_deviation_attribute(element: &DomNode, std_deviation_x: f32, std_deviation_y: f32) {
    static STD_DEVIATION: LazyLock<Utf16FlyString> = LazyLock::new(|| Utf16FlyString::from_utf8("stdDeviation"));
    // NB: A float is written in at most 22 characters, as in "-123456790000000000000".
    let mut value = AsciiBuffer::<48>::new();
    write_ak_formatted(&mut value, std_deviation_x).expect("a float fits in the buffer");
    value.write_char(' ').expect("a space fits in the buffer");
    write_ak_formatted(&mut value, std_deviation_y).expect("a float fits in the buffer");
    // SAFETY: The node is a live element, and the bindings run on the main thread.
    unsafe {
        element_set_attribute_value(
            element.cell(),
            &STD_DEVIATION,
            Utf16String::from_ascii(value.as_bytes()),
        );
    }
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfegaussianblurelement-setstddeviation
pub(crate) fn set_std_deviation(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    std_deviation_x: f32,
    std_deviation_y: f32,
) -> WebIdlResult<()> {
    // Sets the values for attribute stdDeviation.
    //
    // stdDeviationX
    //     The X component of attribute stdDeviation.
    //
    // stdDeviationY
    //     The Y component of attribute stdDeviation.
    set_std_deviation_attribute(this, std_deviation_x, std_deviation_y);
    Ok(())
}

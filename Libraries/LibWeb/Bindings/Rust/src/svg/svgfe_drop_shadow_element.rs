/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDropShadowElement that are implemented in Rust,
//! https://drafts.csswg.org/filter-effects-1/#InterfaceSVGFEDropShadowElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::{SVGAnimatedNumber, ValueRepresented};
use crate::svg::svg_animated_string::SVGAnimatedString;
use crate::svg::svgfe_gaussian_blur_element::set_std_deviation_attribute;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-dx
pub(crate) fn dx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "dx", 2.0, None))
}

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-dy
pub(crate) fn dy(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "dy", 2.0, None))
}

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-stddeviationx
pub(crate) fn std_deviation_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "stdDeviation",
        2.0,
        Some(ValueRepresented::First),
    ))
}

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-stddeviationy
pub(crate) fn std_deviation_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "stdDeviation",
        2.0,
        Some(ValueRepresented::Second),
    ))
}

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-setstddeviation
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

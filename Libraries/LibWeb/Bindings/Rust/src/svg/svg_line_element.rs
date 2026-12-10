/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGLineElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGLineElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__x1
pub(crate) fn x1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x1",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__y1
pub(crate) fn y1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y1",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__x2
pub(crate) fn x2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x2",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__y2
pub(crate) fn y2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y2",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

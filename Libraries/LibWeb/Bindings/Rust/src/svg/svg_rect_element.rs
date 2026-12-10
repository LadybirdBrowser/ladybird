/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGRectElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGRectElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

// AD-HOC: The spec states that the x, y, width, height, rx and ry IDL attributes reflect the respective computed values and their
//         corresponding presentation attributes but other browsers reflect the attribute values instead - see
//         https://github.com/w3c/svgwg/issues/1153

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__rx
pub(crate) fn rx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "rx",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__ry
pub(crate) fn ry(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "ry",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

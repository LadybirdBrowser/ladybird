/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGCircleElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGCircleElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

// AD-HOC: The spec states that the cx, cy and r IDL attributes reflect the respective computed values and their
//         corresponding presentation attributes but other browsers reflect the attribute values instead - see
//         https://github.com/w3c/svgwg/issues/1153

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGCircleElement__cx
pub(crate) fn cx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "cx",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGCircleElement__cy
pub(crate) fn cy(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "cy",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGCircleElement__r
pub(crate) fn r(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "r",
        Directionality::Unspecified,
        LengthValue::number(0.0),
    ))
}

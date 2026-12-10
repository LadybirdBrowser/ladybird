/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGTextPositioningElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/text.html#InterfaceSVGTextPositioningElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length_list::SVGAnimatedLengthList;
use crate::svg::svg_animated_number_list::SVGAnimatedNumberList;
use crate::svg::svg_length::Directionality;

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPositioningElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLengthList>> {
    Ok(SVGAnimatedLengthList::reflect(this, "x", Directionality::Horizontal))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPositioningElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLengthList>> {
    Ok(SVGAnimatedLengthList::reflect(this, "y", Directionality::Vertical))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPositioningElement__dx
pub(crate) fn dx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLengthList>> {
    Ok(SVGAnimatedLengthList::reflect(this, "dx", Directionality::Horizontal))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPositioningElement__dy
pub(crate) fn dy(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLengthList>> {
    Ok(SVGAnimatedLengthList::reflect(this, "dy", Directionality::Vertical))
}

// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPositioningElement__rotate
pub(crate) fn rotate(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumberList>> {
    Ok(SVGAnimatedNumberList::reflect(this, "rotate"))
}

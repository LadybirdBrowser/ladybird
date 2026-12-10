/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGStopElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGStopElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGStopElement__offset
pub(crate) fn offset(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    // https://svgwg.org/svg2-draft/pservers.html#StopElementOffsetAttribute
    Ok(SVGAnimatedNumber::reflect_number_or_percentage(this, "offset", 0.0))
}

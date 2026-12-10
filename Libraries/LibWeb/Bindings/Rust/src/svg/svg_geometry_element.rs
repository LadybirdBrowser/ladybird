/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGeometryElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGeometryElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__pathLength
pub(crate) fn path_length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "pathLength", 0.0, None))
}

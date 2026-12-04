/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGPolylineElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGPolylineElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_animated_points::{self, AnimatedPointsElement};
use crate::svg::svg_point_list::SVGPointList;

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__points
pub(crate) fn points(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGPointList>> {
    svg_animated_points::points(this, cx, AnimatedPointsElement::Polyline)
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__animatedPoints
pub(crate) fn animated_points(this: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGPointList>> {
    svg_animated_points::animated_points(this, cx, AnimatedPointsElement::Polyline)
}

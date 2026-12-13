/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGAnimationElement that are implemented in Rust,
//! https://svgwg.org/specs/animations/#InterfaceSVGAnimationElement

use libweb_rust::svg_animation;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__targetElement
pub(crate) fn target_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { svg_animation::animation_target_element(cx, this.cell()) }.map(node_of))
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getStartTime
pub(crate) fn get_start_time(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    svg_animation::start_time(cx, this.cell())
        .ok_or_else(|| dom_exception("InvalidStateError", "The animation element has no current interval"))
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getCurrentTime
pub(crate) fn get_current_time(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    Ok(svg_animation::current_time(cx, this.cell()))
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__getSimpleDuration
pub(crate) fn get_simple_duration(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    svg_animation::simple_duration_in_seconds(cx, this.cell())
        .ok_or_else(|| dom_exception("NotSupportedError", "The simple duration is indefinite"))
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__beginElement
pub(crate) fn begin_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Creates a begin instance time for the current time. The new instance time is added to the begin instance times
    // list. The behavior of this method is equivalent to beginElementAt(0).
    begin_element_at(this, cx, 0.0)
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__beginElementAt
pub(crate) fn begin_element_at(this: &DomNode, cx: &BrandedCallContext<'_>, offset: f32) -> WebIdlResult<()> {
    svg_animation::begin_element_at(cx, this.cell(), offset);
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__endElement
pub(crate) fn end_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // Creates an end instance time for the current time. The new instance time is added to the end instance times
    // list. The behavior of this method is equivalent to endElementAt(0).
    end_element_at(this, cx, 0.0)
}

// https://svgwg.org/specs/animations/#__svg__SVGAnimationElement__endElementAt
pub(crate) fn end_element_at(this: &DomNode, cx: &BrandedCallContext<'_>, offset: f32) -> WebIdlResult<()> {
    svg_animation::end_element_at(cx, this.cell(), offset);
    Ok(())
}

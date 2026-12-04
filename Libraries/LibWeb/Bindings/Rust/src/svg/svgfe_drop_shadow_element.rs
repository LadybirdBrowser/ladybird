/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDropShadowElement that are implemented in Rust,
//! https://drafts.csswg.org/filter-effects-1/#InterfaceSVGFEDropShadowElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svgfe_gaussian_blur_element::set_std_deviation_attribute;

/// https://drafts.csswg.org/filter-effects-1/#dom-svgfedropshadowelement-setstddeviation
pub(crate) fn set_std_deviation(
    this: &DomNode,
    _: &mut CallContext,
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

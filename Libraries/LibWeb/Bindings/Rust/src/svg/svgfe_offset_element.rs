/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEOffsetElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEOffsetElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_number::SVGAnimatedNumber;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeoffsetelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeoffsetelement-dx
    dx: SVGAnimatedNumber("dx", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeoffsetelement-dy
    dy: SVGAnimatedNumber("dy", 0.0, None);
}

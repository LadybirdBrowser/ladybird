/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEPointLightElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEPointLightElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfepointlightelement-x
    x: SVGAnimatedNumber("x", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfepointlightelement-y
    y: SVGAnimatedNumber("y", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfepointlightelement-z
    z: SVGAnimatedNumber("z", 0.0, None);
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDistantLightElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEDistantLightElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedistantlightelement-azimuth
    azimuth: SVGAnimatedNumber("azimuth", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedistantlightelement-elevation
    elevation: SVGAnimatedNumber("elevation", 0.0, None);
}

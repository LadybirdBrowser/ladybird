/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFESpotLightElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFESpotLightElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-x
    x: SVGAnimatedNumber("x", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-y
    y: SVGAnimatedNumber("y", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-z
    z: SVGAnimatedNumber("z", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsatx
    points_at_x: SVGAnimatedNumber("pointsAtX", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsaty
    points_at_y: SVGAnimatedNumber("pointsAtY", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsatz
    points_at_z: SVGAnimatedNumber("pointsAtZ", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-specularexponent
    specular_exponent: SVGAnimatedNumber("specularExponent", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-limitingconeangle
    limiting_cone_angle: SVGAnimatedNumber("limitingConeAngle", 0.0, None);
}

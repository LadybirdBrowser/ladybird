/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDiffuseLightingElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEDiffuseLightingElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-surfacescale
    surface_scale: SVGAnimatedNumber("surfaceScale", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-diffuseconstant
    diffuse_constant: SVGAnimatedNumber("diffuseConstant", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-kernelunitlengthx
    kernel_unit_length_x: SVGAnimatedNumber(
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::First)
    );
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-kernelunitlengthy
    kernel_unit_length_y: SVGAnimatedNumber(
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second)
    );
}

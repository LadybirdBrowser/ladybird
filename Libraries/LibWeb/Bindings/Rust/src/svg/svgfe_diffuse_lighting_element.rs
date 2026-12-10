/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDiffuseLightingElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEDiffuseLightingElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-surfacescale
pub(crate) fn surface_scale(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "surfaceScale", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-diffuseconstant
pub(crate) fn diffuse_constant(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "diffuseConstant", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-kernelunitlengthx
pub(crate) fn kernel_unit_length_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfediffuselightingelement-kernelunitlengthy
pub(crate) fn kernel_unit_length_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second),
    ))
}

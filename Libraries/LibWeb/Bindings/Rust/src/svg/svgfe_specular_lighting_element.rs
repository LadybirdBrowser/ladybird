/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFESpecularLightingElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFESpecularLightingElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-surfacescale
pub(crate) fn surface_scale(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "surfaceScale", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-specularconstant
pub(crate) fn specular_constant(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "specularConstant", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-specularexponent
pub(crate) fn specular_exponent(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "specularExponent", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-kernelunitlengthx
pub(crate) fn kernel_unit_length_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespecularlightingelement-kernelunitlengthy
pub(crate) fn kernel_unit_length_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second),
    ))
}

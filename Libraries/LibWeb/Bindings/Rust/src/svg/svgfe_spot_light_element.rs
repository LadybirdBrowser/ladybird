/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFESpotLightElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFESpotLightElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "x", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "y", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-z
pub(crate) fn z(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "z", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsatx
pub(crate) fn points_at_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "pointsAtX", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsaty
pub(crate) fn points_at_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "pointsAtY", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-pointsatz
pub(crate) fn points_at_z(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "pointsAtZ", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-specularexponent
pub(crate) fn specular_exponent(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "specularExponent", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfespotlightelement-limitingconeangle
pub(crate) fn limiting_cone_angle(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "limitingConeAngle", 0.0, None))
}

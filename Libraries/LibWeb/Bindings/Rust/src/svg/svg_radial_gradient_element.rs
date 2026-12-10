/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGRadialGradientElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGRadialGradientElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__cx
pub(crate) fn cx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "cx",
        Directionality::Horizontal,
        LengthValue::percentage(50.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__cy
pub(crate) fn cy(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "cy",
        Directionality::Vertical,
        LengthValue::percentage(50.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__r
pub(crate) fn r(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "r",
        Directionality::Unspecified,
        LengthValue::percentage(50.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fx
pub(crate) fn fx(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "fx",
        Directionality::Horizontal,
        LengthValue::percentage(50.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fy
pub(crate) fn fy(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "fy",
        Directionality::Vertical,
        LengthValue::percentage(50.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fr
pub(crate) fn fr(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "fr",
        Directionality::Unspecified,
        LengthValue::percentage(0.0),
    ))
}

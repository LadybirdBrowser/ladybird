/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGImageElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/embedded.html#InterfaceSVGImageElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

pub(crate) use crate::svg::svg_fit_to_view_box::preserve_aspect_ratio;
pub(crate) use crate::svg::svg_uri_reference::href;

/// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

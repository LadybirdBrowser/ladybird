/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGUseElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/struct.html#InterfaceSVGUseElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

pub(crate) use crate::svg::svg_uri_reference::href;

reflecting_attributes! {
    /// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGUseElement__x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGUseElement__y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGUseElement__width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGUseElement__height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Number(0.0));
}

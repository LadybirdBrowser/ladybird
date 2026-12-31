/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGImageElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/embedded.html#InterfaceSVGImageElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

// INTEROP: SVG image elements have the decode() method of img elements in other engines.
pub(crate) use crate::html::html_image_element::decode;
pub(crate) use crate::svg::svg_fit_to_view_box::preserve_aspect_ratio;
pub(crate) use crate::svg::svg_uri_reference::href;

reflecting_attributes! {
    /// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/embedded.html#__svg__SVGImageElement__height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Number(0.0));
}

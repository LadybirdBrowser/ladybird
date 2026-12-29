/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGRectElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGRectElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

// AD-HOC: The spec states that the x, y, width, height, rx and ry IDL attributes reflect the respective computed values and their
//         corresponding presentation attributes but other browsers reflect the attribute values instead - see
//         https://github.com/w3c/svgwg/issues/1153

reflecting_attributes! {
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__rx
    rx: SVGAnimatedLength("rx", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/shapes.html#__svg__SVGRectElement__ry
    ry: SVGAnimatedLength("ry", Directionality::Vertical, LengthValue::Number(0.0));
}

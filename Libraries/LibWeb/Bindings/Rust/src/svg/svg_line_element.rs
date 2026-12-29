/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGLineElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGLineElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

reflecting_attributes! {
    /// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__x1
    x1: SVGAnimatedLength("x1", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__y1
    y1: SVGAnimatedLength("y1", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__x2
    x2: SVGAnimatedLength("x2", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGLineElement__y2
    y2: SVGAnimatedLength("y2", Directionality::Vertical, LengthValue::Number(0.0));
}

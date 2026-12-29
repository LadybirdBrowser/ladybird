/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGLinearGradientElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGLinearGradientElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

reflecting_attributes! {
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGLinearGradientElement__x1
    x1: SVGAnimatedLength("x1", Directionality::Horizontal, LengthValue::Percentage(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGLinearGradientElement__y1
    y1: SVGAnimatedLength("y1", Directionality::Vertical, LengthValue::Percentage(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGLinearGradientElement__x2
    x2: SVGAnimatedLength("x2", Directionality::Horizontal, LengthValue::Percentage(100.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGLinearGradientElement__y2
    y2: SVGAnimatedLength("y2", Directionality::Vertical, LengthValue::Percentage(0.0));
}

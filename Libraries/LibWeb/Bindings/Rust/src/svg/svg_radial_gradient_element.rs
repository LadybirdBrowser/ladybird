/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGRadialGradientElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGRadialGradientElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

reflecting_attributes! {
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__cx
    cx: SVGAnimatedLength("cx", Directionality::Horizontal, LengthValue::Percentage(50.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__cy
    cy: SVGAnimatedLength("cy", Directionality::Vertical, LengthValue::Percentage(50.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__r
    r: SVGAnimatedLength("r", Directionality::Unspecified, LengthValue::Percentage(50.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fx
    fx: SVGAnimatedLength("fx", Directionality::Horizontal, LengthValue::Percentage(50.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fy
    fy: SVGAnimatedLength("fy", Directionality::Vertical, LengthValue::Percentage(50.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGRadialGradientElement__fr
    fr: SVGAnimatedLength("fr", Directionality::Unspecified, LengthValue::Percentage(0.0));
}

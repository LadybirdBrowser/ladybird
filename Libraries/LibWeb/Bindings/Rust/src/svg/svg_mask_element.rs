/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGMaskElement that are implemented in Rust,
//! https://drafts.fxtf.org/css-masking/#InterfaceSVGMaskElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};
use crate::svg::svg_unit_types::{
    SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, SVG_UNIT_TYPE_USERSPACEONUSE,
};

reflecting_attributes! {
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-maskunits
    mask_units: SVGAnimatedEnumeration("maskUnits", &SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX);
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-maskcontentunits
    mask_content_units: SVGAnimatedEnumeration(
        "maskContentUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE
    );
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Percentage(-10.0));
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Percentage(-10.0));
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Percentage(120.0));
    /// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Percentage(120.0));
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFECompositeElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFECompositeElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::SVGAnimatedNumber;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the operator attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-fecomposite-operator
static OPERATOR_KEYWORDS: [Keyword; 7] = [
    Keyword::new("over", 1),
    Keyword::new("in", 2),
    Keyword::new("out", 3),
    Keyword::new("atop", 4),
    Keyword::new("xor", 5),
    Keyword::new("arithmetic", 6),
    // INTEROP: Firefox and WebKit expose SVG_FECOMPOSITE_OPERATOR_LIGHTER as 7.
    Keyword::new("lighter", 7),
];

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-in2
    in2: SVGAnimatedString("in2", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-operator
    operator: SVGAnimatedEnumeration("operator", &OPERATOR_KEYWORDS, 1);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k1
    k1: SVGAnimatedNumber("k1", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k2
    k2: SVGAnimatedNumber("k2", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k3
    k3: SVGAnimatedNumber("k3", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k4
    k4: SVGAnimatedNumber("k4", 0.0, None);
}

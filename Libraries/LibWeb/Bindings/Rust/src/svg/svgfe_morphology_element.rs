/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEMorphologyElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEMorphologyElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the operator attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-femorphology-operator
static OPERATOR_KEYWORDS: [Keyword; 2] = [Keyword::new("erode", 1), Keyword::new("dilate", 2)];

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-operator
    operator: SVGAnimatedEnumeration("operator", &OPERATOR_KEYWORDS, 1);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-radiusx
    radius_x: SVGAnimatedNumber("radius", 0.0, Some(svg_animated_number::ValueRepresented::First));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-radiusy
    radius_y: SVGAnimatedNumber("radius", 0.0, Some(svg_animated_number::ValueRepresented::Second));
}

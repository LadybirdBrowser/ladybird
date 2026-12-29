/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEConvolveMatrixElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEConvolveMatrixElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_boolean::SVGAnimatedBoolean;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_integer::{self, SVGAnimatedInteger};
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_number_list::SVGAnimatedNumberList;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the edgeMode attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feconvolvematrix-edgemode
static EDGE_MODE_KEYWORDS: [Keyword; 3] = [
    Keyword::new("duplicate", 1),
    Keyword::new("wrap", 2),
    Keyword::new("none", 3),
];

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-orderx
    order_x: SVGAnimatedInteger("order", 3, Some(svg_animated_integer::ValueRepresented::First));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-ordery
    order_y: SVGAnimatedInteger("order", 3, Some(svg_animated_integer::ValueRepresented::Second));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelmatrix
    kernel_matrix: SVGAnimatedNumberList("kernelMatrix");
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-divisor
    divisor: SVGAnimatedNumber("divisor", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-bias
    bias: SVGAnimatedNumber("bias", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-targetx
    target_x: SVGAnimatedInteger("targetX", 0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-targety
    target_y: SVGAnimatedInteger("targetY", 0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-edgemode
    edge_mode: SVGAnimatedEnumeration("edgeMode", &EDGE_MODE_KEYWORDS, 1);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelunitlengthx
    kernel_unit_length_x: SVGAnimatedNumber(
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::First)
    );
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelunitlengthy
    kernel_unit_length_y: SVGAnimatedNumber(
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second)
    );
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-preservealpha
    preserve_alpha: SVGAnimatedBoolean("preserveAlpha", false);
}

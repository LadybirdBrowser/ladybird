/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEConvolveMatrixElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEConvolveMatrixElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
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

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-orderx
pub(crate) fn order_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedInteger>> {
    Ok(SVGAnimatedInteger::reflect(
        this,
        "order",
        3,
        Some(svg_animated_integer::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-ordery
pub(crate) fn order_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedInteger>> {
    Ok(SVGAnimatedInteger::reflect(
        this,
        "order",
        3,
        Some(svg_animated_integer::ValueRepresented::Second),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelmatrix
pub(crate) fn kernel_matrix(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumberList>> {
    Ok(SVGAnimatedNumberList::reflect(this, "kernelMatrix"))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-divisor
pub(crate) fn divisor(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "divisor", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-bias
pub(crate) fn bias(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "bias", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-targetx
pub(crate) fn target_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedInteger>> {
    Ok(SVGAnimatedInteger::reflect(this, "targetX", 0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-targety
pub(crate) fn target_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedInteger>> {
    Ok(SVGAnimatedInteger::reflect(this, "targetY", 0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-edgemode
pub(crate) fn edge_mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "edgeMode",
        &EDGE_MODE_KEYWORDS,
        1,
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelunitlengthx
pub(crate) fn kernel_unit_length_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-kernelunitlengthy
pub(crate) fn kernel_unit_length_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "kernelUnitLength",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeconvolvematrixelement-preservealpha
pub(crate) fn preserve_alpha(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedBoolean>> {
    Ok(SVGAnimatedBoolean::reflect(this, "preserveAlpha", false))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFECompositeElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFECompositeElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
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
    // NB: "lighter" is a valid value that has no constant in the IDL, so its numeric type value is
    //     SVG_FECOMPOSITE_OPERATOR_UNKNOWN.
    Keyword::new("lighter", 0),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-in2
pub(crate) fn in2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in2", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-operator
pub(crate) fn operator(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "operator", &OPERATOR_KEYWORDS, 1))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k1
pub(crate) fn k1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "k1", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k2
pub(crate) fn k2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "k2", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k3
pub(crate) fn k3(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "k3", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecompositeelement-k4
pub(crate) fn k4(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "k4", 0.0, None))
}

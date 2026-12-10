/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEMorphologyElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEMorphologyElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the operator attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-femorphology-operator
static OPERATOR_KEYWORDS: [Keyword; 2] = [Keyword::new("erode", 1), Keyword::new("dilate", 2)];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-operator
pub(crate) fn operator(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "operator", &OPERATOR_KEYWORDS, 1))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-radiusx
pub(crate) fn radius_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "radius",
        0.0,
        Some(svg_animated_number::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfemorphologyelement-radiusy
pub(crate) fn radius_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "radius",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second),
    ))
}

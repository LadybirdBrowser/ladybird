/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEColorMatrixElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEColorMatrixElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number_list::SVGAnimatedNumberList;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the type attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-fecolormatrix-type
static TYPE_KEYWORDS: [Keyword; 4] = [
    Keyword::new("matrix", 1),
    Keyword::new("saturate", 2),
    Keyword::new("hueRotate", 3),
    Keyword::new("luminanceToAlpha", 4),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecolormatrixelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecolormatrixelement-type
pub(crate) fn r#type(this: &DomNode, _: &CallContext) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "type", &TYPE_KEYWORDS, 1))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfecolormatrixelement-values
pub(crate) fn values(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumberList>> {
    Ok(SVGAnimatedNumberList::reflect(this, "values"))
}

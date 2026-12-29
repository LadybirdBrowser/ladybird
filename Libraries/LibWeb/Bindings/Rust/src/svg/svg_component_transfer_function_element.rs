/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGComponentTransferFunctionElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGComponentTransferFunctionElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::SVGAnimatedNumber;
use crate::svg::svg_animated_number_list::SVGAnimatedNumberList;

/// The values of the type attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-fecomponenttransfer-type
static TYPE_KEYWORDS: [Keyword; 5] = [
    Keyword::new("identity", 1),
    Keyword::new("table", 2),
    Keyword::new("discrete", 3),
    Keyword::new("linear", 4),
    Keyword::new("gamma", 5),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-type
pub(crate) fn r#type(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "type", &TYPE_KEYWORDS, 1))
}

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-tablevalues
    table_values: SVGAnimatedNumberList("tableValues");
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-slope
    slope: SVGAnimatedNumber("slope", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-intercept
    intercept: SVGAnimatedNumber("intercept", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-amplitude
    amplitude: SVGAnimatedNumber("amplitude", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-exponent
    exponent: SVGAnimatedNumber("exponent", 1.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-offset
    offset: SVGAnimatedNumber("offset", 0.0, None);
}

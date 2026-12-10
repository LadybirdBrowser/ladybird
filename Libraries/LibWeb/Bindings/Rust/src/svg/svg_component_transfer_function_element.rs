/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGComponentTransferFunctionElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGComponentTransferFunctionElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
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
pub(crate) fn r#type(this: &DomNode, _: &CallContext) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "type", &TYPE_KEYWORDS, 1))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-tablevalues
pub(crate) fn table_values(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumberList>> {
    Ok(SVGAnimatedNumberList::reflect(this, "tableValues"))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-slope
pub(crate) fn slope(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "slope", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-intercept
pub(crate) fn intercept(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "intercept", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-amplitude
pub(crate) fn amplitude(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "amplitude", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-exponent
pub(crate) fn exponent(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "exponent", 1.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgcomponenttransferfunctionelement-offset
pub(crate) fn offset(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "offset", 0.0, None))
}

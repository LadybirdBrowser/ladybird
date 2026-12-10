/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDisplacementMapElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEDisplacementMapElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::SVGAnimatedNumber;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the xChannelSelector and yChannelSelector attributes,
/// https://drafts.fxtf.org/filter-effects/#element-attrdef-fedisplacementmap-xchannelselector
static CHANNEL_SELECTOR_KEYWORDS: [Keyword; 4] = [
    Keyword::new("R", 1),
    Keyword::new("G", 2),
    Keyword::new("B", 3),
    Keyword::new("A", 4),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-in2
pub(crate) fn in2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in2", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-scale
pub(crate) fn scale(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "scale", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-xchannelselector
pub(crate) fn x_channel_selector(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "xChannelSelector",
        &CHANNEL_SELECTOR_KEYWORDS,
        4,
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-ychannelselector
pub(crate) fn y_channel_selector(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "yChannelSelector",
        &CHANNEL_SELECTOR_KEYWORDS,
        4,
    ))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGTextContentElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/text.html#InterfaceSVGTextContentElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__LENGTHADJUST_SPACING
const LENGTHADJUST_SPACING: u16 = 1;

/// The values of the lengthAdjust attribute, https://svgwg.org/svg2-draft/text.html#TextElementLengthAdjustAttribute
static LENGTH_ADJUST_KEYWORDS: [Keyword; 2] = [
    Keyword::new("spacing", LENGTHADJUST_SPACING),
    Keyword::new("spacingAndGlyphs", 2),
];

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__textLength
pub(crate) fn text_length(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    // The initial value of the ‘textLength’ content attribute is defined to equal the user-agent's calculated length
    // for the element.
    // FIXME: Use the calculated length of the element as the initial value, rather than 0.
    Ok(SVGAnimatedLength::reflect(
        this,
        "textLength",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextContentElement__lengthAdjust
pub(crate) fn length_adjust(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "lengthAdjust",
        &LENGTH_ADJUST_KEYWORDS,
        LENGTHADJUST_SPACING,
    ))
}

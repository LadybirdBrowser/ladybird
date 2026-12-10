/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGTextPathElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/text.html#InterfaceSVGTextPathElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};

pub(crate) use crate::svg::svg_uri_reference::href;

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPathElement__TEXTPATH_METHODTYPE_ALIGN
const TEXTPATH_METHODTYPE_ALIGN: u16 = 1;

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPathElement__TEXTPATH_SPACINGTYPE_EXACT
const TEXTPATH_SPACINGTYPE_EXACT: u16 = 2;

/// The values of the method attribute, https://svgwg.org/svg2-draft/text.html#TextPathElementMethodAttribute
static METHOD_KEYWORDS: [Keyword; 2] = [
    Keyword::new("align", TEXTPATH_METHODTYPE_ALIGN),
    Keyword::new("stretch", 2),
];

/// The values of the spacing attribute, https://svgwg.org/svg2-draft/text.html#TextPathElementSpacingAttribute
static SPACING_KEYWORDS: [Keyword; 2] = [
    Keyword::new("auto", 1),
    Keyword::new("exact", TEXTPATH_SPACINGTYPE_EXACT),
];

/// https://w3c.github.io/svgwg/svg2-draft/text.html#__svg__SVGTextPathElement__startOffset
pub(crate) fn start_offset(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "startOffset",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPathElement__method
pub(crate) fn method(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "method",
        &METHOD_KEYWORDS,
        TEXTPATH_METHODTYPE_ALIGN,
    ))
}

/// https://svgwg.org/svg2-draft/text.html#__svg__SVGTextPathElement__spacing
pub(crate) fn spacing(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "spacing",
        &SPACING_KEYWORDS,
        TEXTPATH_SPACINGTYPE_EXACT,
    ))
}

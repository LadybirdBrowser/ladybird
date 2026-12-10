/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGradientElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGGradientElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_unit_types::{SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX};

pub(crate) use crate::svg::svg_uri_reference::href;

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGGradientElement__SVG_SPREADMETHOD_PAD
const SVG_SPREADMETHOD_PAD: u16 = 1;

/// The values of the spreadMethod attribute, https://svgwg.org/svg2-draft/pservers.html#LinearGradientElementSpreadMethodAttribute
static SPREAD_METHOD_KEYWORDS: [Keyword; 3] = [
    Keyword::new("pad", SVG_SPREADMETHOD_PAD),
    Keyword::new("reflect", 2),
    Keyword::new("repeat", 3),
];

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGGradientElement__gradientUnits
pub(crate) fn gradient_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "gradientUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_OBJECTBOUNDINGBOX,
    ))
}

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGGradientElement__spreadMethod
pub(crate) fn spread_method(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "spreadMethod",
        &SPREAD_METHOD_KEYWORDS,
        SVG_SPREADMETHOD_PAD,
    ))
}

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGGradientElement__gradientTransform
pub(crate) fn gradient_transform(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedTransformList>> {
    // The gradientTransform IDL attribute reflects the computed value of the transform property and the
    // 'gradientTransform' presentation attribute for ‘linearGradient’ and ‘radialGradient’ elements.
    // FIXME: Reflect the computed value of the transform property rather than only the presentation attribute.
    Ok(SVGAnimatedTransformList::reflect(this, "gradientTransform"))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGPatternElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/pservers.html#InterfaceSVGPatternElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_length::{Directionality, LengthValue};
use crate::svg::svg_unit_types::{
    SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, SVG_UNIT_TYPE_USERSPACEONUSE,
};

pub(crate) use crate::svg::svg_fit_to_view_box::{preserve_aspect_ratio, view_box};
pub(crate) use crate::svg::svg_uri_reference::href;

reflecting_attributes! {
    /// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGPatternElement__patternUnits
    pattern_units: SVGAnimatedEnumeration("patternUnits", &SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX);
    /// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGPatternElement__patternContentUnits
    pattern_content_units: SVGAnimatedEnumeration(
        "patternContentUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE
    );
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Number(0.0));
    /// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Number(0.0));
}

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGPatternElement__patternTransform
pub(crate) fn pattern_transform(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedTransformList>> {
    // The patternTransform IDL attribute reflects the computed value of the transform property and the
    // ‘patternTransform’ presentation attribute.
    // FIXME: Reflect the computed value of the transform property rather than only the presentation attribute.
    Ok(SVGAnimatedTransformList::reflect(this, "patternTransform"))
}

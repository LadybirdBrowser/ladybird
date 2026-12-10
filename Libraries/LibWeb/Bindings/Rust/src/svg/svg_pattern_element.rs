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
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_length::{Directionality, LengthValue};
use crate::svg::svg_unit_types::{
    SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, SVG_UNIT_TYPE_USERSPACEONUSE,
};

pub(crate) use crate::svg::svg_fit_to_view_box::{preserve_aspect_ratio, view_box};
pub(crate) use crate::svg::svg_uri_reference::href;

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGPatternElement__patternUnits
pub(crate) fn pattern_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "patternUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_OBJECTBOUNDINGBOX,
    ))
}

/// https://svgwg.org/svg2-draft/pservers.html#__svg__SVGPatternElement__patternContentUnits
pub(crate) fn pattern_content_units(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "patternContentUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE,
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/pservers.html#__svg__SVGPatternElement__height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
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

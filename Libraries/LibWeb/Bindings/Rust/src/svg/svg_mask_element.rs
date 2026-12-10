/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGMaskElement that are implemented in Rust,
//! https://drafts.fxtf.org/css-masking/#InterfaceSVGMaskElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue};
use crate::svg::svg_unit_types::{
    SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, SVG_UNIT_TYPE_USERSPACEONUSE,
};

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-maskunits
pub(crate) fn mask_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "maskUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_OBJECTBOUNDINGBOX,
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-maskcontentunits
pub(crate) fn mask_content_units(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "maskContentUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE,
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::percentage(-10.0),
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::percentage(-10.0),
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::percentage(120.0),
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgmaskelement-height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::percentage(120.0),
    ))
}

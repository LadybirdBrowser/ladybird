/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFilterElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFilterElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_animated_string::SVGAnimatedString;
use crate::svg::svg_length::{Directionality, LengthValue};
use crate::svg::svg_unit_types::{
    SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, SVG_UNIT_TYPE_USERSPACEONUSE,
};
use crate::svg::svg_uri_reference::{SupportsXLinkHref, href_of};

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-filterunits
pub(crate) fn filter_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "filterUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_OBJECTBOUNDINGBOX,
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-primitiveunits
pub(crate) fn primitive_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "primitiveUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE,
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::percentage(-10.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::percentage(-10.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::percentage(120.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterelement-height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::percentage(120.0),
    ))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGURIReference__href
pub(crate) fn href(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    // NB: The filter element does not support the deprecated ‘xlink:href’ attribute.
    href_of(this, SupportsXLinkHref::No)
}

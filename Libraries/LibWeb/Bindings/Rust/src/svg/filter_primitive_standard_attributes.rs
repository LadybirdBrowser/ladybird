/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the SVGFilterPrimitiveStandardAttributes mixin, which the interfaces of the filter primitive elements
//! include, https://drafts.fxtf.org/filter-effects/#InterfaceSVGFilterPrimitiveStandardAttributes

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_animated_string::SVGAnimatedString;
use crate::svg::svg_length::{Directionality, LengthValue};

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::percentage(0.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::percentage(0.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::percentage(100.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::percentage(100.0),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-result
pub(crate) fn result(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "result", false))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGClipPathElement that are implemented in Rust,
//! https://drafts.fxtf.org/css-masking/#InterfaceSVGClipPathElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_unit_types::{SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_USERSPACEONUSE};

/// https://drafts.fxtf.org/css-masking/#dom-svgclippathelement-clippathunits
pub(crate) fn clip_path_units(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "clipPathUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE,
    ))
}

/// https://drafts.fxtf.org/css-masking/#dom-svgclippathelement-transform
pub(crate) fn transform(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedTransformList>> {
    // FIXME: Reflect the computed value of the transform property rather than only the presentation attribute.
    Ok(SVGAnimatedTransformList::reflect(this, "transform"))
}

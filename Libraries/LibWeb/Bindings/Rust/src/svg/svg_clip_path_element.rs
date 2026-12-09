/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGClipPathElement that are implemented in Rust,
//! https://drafts.fxtf.org/css-masking/#InterfaceSVGClipPathElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_animated_enumeration::SVGAnimatedEnumeration;
use crate::svg::svg_unit_types::{SVG_UNIT_TYPE_KEYWORDS, SVG_UNIT_TYPE_USERSPACEONUSE};

/// https://drafts.fxtf.org/css-masking/#dom-svgclippathelement-clippathunits
pub(crate) fn clip_path_units(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "clipPathUnits",
        &SVG_UNIT_TYPE_KEYWORDS,
        SVG_UNIT_TYPE_USERSPACEONUSE,
    ))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGUnitTypes, https://svgwg.org/svg2-draft/types.html#InterfaceSVGUnitTypes

use libjs_rust::api::Trace;

use crate::bindings::interface::Wrappable;
use crate::svg::svg_animated_enumeration::Keyword;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGUnitTypes
// NB: The interface only holds constants, so nothing makes one.
#[derive(Trace)]
pub(crate) struct SVGUnitTypes;

impl Wrappable for SVGUnitTypes {}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGUnitTypes__SVG_UNIT_TYPE_USERSPACEONUSE
pub(crate) const SVG_UNIT_TYPE_USERSPACEONUSE: u16 = 1;

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGUnitTypes__SVG_UNIT_TYPE_OBJECTBOUNDINGBOX
pub(crate) const SVG_UNIT_TYPE_OBJECTBOUNDINGBOX: u16 = 2;

/// The values of the attributes whose values are the unit types, as the SVGUnitTypes interface lists them.
pub(crate) static SVG_UNIT_TYPE_KEYWORDS: [Keyword; 2] = [
    Keyword::new("userSpaceOnUse", SVG_UNIT_TYPE_USERSPACEONUSE),
    Keyword::new("objectBoundingBox", SVG_UNIT_TYPE_OBJECTBOUNDINGBOX),
];

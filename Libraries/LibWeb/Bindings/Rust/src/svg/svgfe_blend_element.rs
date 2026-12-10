/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEBlendElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEBlendElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the mode attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feblend-mode
static MODE_KEYWORDS: [Keyword; 16] = [
    Keyword::new("normal", 1),
    Keyword::new("multiply", 2),
    Keyword::new("screen", 3),
    Keyword::new("darken", 4),
    Keyword::new("lighten", 5),
    Keyword::new("overlay", 6),
    Keyword::new("color-dodge", 7),
    Keyword::new("color-burn", 8),
    Keyword::new("hard-light", 9),
    Keyword::new("soft-light", 10),
    Keyword::new("difference", 11),
    Keyword::new("exclusion", 12),
    Keyword::new("hue", 13),
    Keyword::new("saturation", 14),
    Keyword::new("color", 15),
    Keyword::new("luminosity", 16),
];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeblendelement-in1
pub(crate) fn in1(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeblendelement-in2
pub(crate) fn in2(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedString>> {
    Ok(SVGAnimatedString::reflect(this, "in2", false))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeblendelement-mode
pub(crate) fn mode(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "mode", &MODE_KEYWORDS, 1))
}

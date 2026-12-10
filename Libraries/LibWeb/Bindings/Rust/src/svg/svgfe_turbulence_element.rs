/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFETurbulenceElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFETurbulenceElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{CallContext, WebIdlResult};
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_integer::SVGAnimatedInteger;
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the stitchTiles attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feturbulence-stitchtiles
static STITCH_TILES_KEYWORDS: [Keyword; 2] = [Keyword::new("stitch", 1), Keyword::new("noStitch", 2)];

/// The values of the type attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feturbulence-type
static TYPE_KEYWORDS: [Keyword; 2] = [Keyword::new("fractalNoise", 1), Keyword::new("turbulence", 2)];

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-basefrequencyx
pub(crate) fn base_frequency_x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "baseFrequency",
        0.0,
        Some(svg_animated_number::ValueRepresented::First),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-basefrequencyy
pub(crate) fn base_frequency_y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(
        this,
        "baseFrequency",
        0.0,
        Some(svg_animated_number::ValueRepresented::Second),
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-numoctaves
pub(crate) fn num_octaves(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedInteger>> {
    Ok(SVGAnimatedInteger::reflect(this, "numOctaves", 1, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-seed
pub(crate) fn seed(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "seed", 0.0, None))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-stitchtiles
pub(crate) fn stitch_tiles(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(
        this,
        "stitchTiles",
        &STITCH_TILES_KEYWORDS,
        2,
    ))
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-type
pub(crate) fn r#type(this: &DomNode, _: &CallContext) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "type", &TYPE_KEYWORDS, 2))
}

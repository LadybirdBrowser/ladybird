/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFETurbulenceElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFETurbulenceElement

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_integer::SVGAnimatedInteger;
use crate::svg::svg_animated_number::{self, SVGAnimatedNumber};

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the stitchTiles attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feturbulence-stitchtiles
static STITCH_TILES_KEYWORDS: [Keyword; 2] = [Keyword::new("stitch", 1), Keyword::new("noStitch", 2)];

/// The values of the type attribute, https://drafts.fxtf.org/filter-effects/#element-attrdef-feturbulence-type
static TYPE_KEYWORDS: [Keyword; 2] = [Keyword::new("fractalNoise", 1), Keyword::new("turbulence", 2)];

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-basefrequencyx
    base_frequency_x: SVGAnimatedNumber("baseFrequency", 0.0, Some(svg_animated_number::ValueRepresented::First));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-basefrequencyy
    base_frequency_y: SVGAnimatedNumber("baseFrequency", 0.0, Some(svg_animated_number::ValueRepresented::Second));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-numoctaves
    num_octaves: SVGAnimatedInteger("numOctaves", 1, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-seed
    seed: SVGAnimatedNumber("seed", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-stitchtiles
    stitch_tiles: SVGAnimatedEnumeration("stitchTiles", &STITCH_TILES_KEYWORDS, 2);
}

/// https://drafts.fxtf.org/filter-effects/#dom-svgfeturbulenceelement-type
pub(crate) fn r#type(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedEnumeration>> {
    Ok(SVGAnimatedEnumeration::reflect(this, "type", &TYPE_KEYWORDS, 2))
}

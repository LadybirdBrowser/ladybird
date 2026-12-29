/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGFEDisplacementMapElement that are implemented in Rust,
//! https://drafts.fxtf.org/filter-effects/#InterfaceSVGFEDisplacementMapElement

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_enumeration::{Keyword, SVGAnimatedEnumeration};
use crate::svg::svg_animated_number::SVGAnimatedNumber;
use crate::svg::svg_animated_string::SVGAnimatedString;

pub(crate) use crate::svg::filter_primitive_standard_attributes::{height, result, width, x, y};

/// The values of the xChannelSelector and yChannelSelector attributes,
/// https://drafts.fxtf.org/filter-effects/#element-attrdef-fedisplacementmap-xchannelselector
static CHANNEL_SELECTOR_KEYWORDS: [Keyword; 4] = [
    Keyword::new("R", 1),
    Keyword::new("G", 2),
    Keyword::new("B", 3),
    Keyword::new("A", 4),
];

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-in1
    in1: SVGAnimatedString("in", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-in2
    in2: SVGAnimatedString("in2", false);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-scale
    scale: SVGAnimatedNumber("scale", 0.0, None);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-xchannelselector
    x_channel_selector: SVGAnimatedEnumeration("xChannelSelector", &CHANNEL_SELECTOR_KEYWORDS, 4);
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfedisplacementmapelement-ychannelselector
    y_channel_selector: SVGAnimatedEnumeration("yChannelSelector", &CHANNEL_SELECTOR_KEYWORDS, 4);
}

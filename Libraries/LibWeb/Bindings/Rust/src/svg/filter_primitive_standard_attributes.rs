/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the SVGFilterPrimitiveStandardAttributes mixin, which the interfaces of the filter primitive elements
//! include, https://drafts.fxtf.org/filter-effects/#InterfaceSVGFilterPrimitiveStandardAttributes

use crate::svg::reflection::reflecting_attributes;
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_animated_string::SVGAnimatedString;
use crate::svg::svg_length::{Directionality, LengthValue};

reflecting_attributes! {
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-x
    x: SVGAnimatedLength("x", Directionality::Horizontal, LengthValue::Percentage(0.0));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-y
    y: SVGAnimatedLength("y", Directionality::Vertical, LengthValue::Percentage(0.0));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-width
    width: SVGAnimatedLength("width", Directionality::Horizontal, LengthValue::Percentage(100.0));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-height
    height: SVGAnimatedLength("height", Directionality::Vertical, LengthValue::Percentage(100.0));
    /// https://drafts.fxtf.org/filter-effects/#dom-svgfilterprimitivestandardattributes-result
    result: SVGAnimatedString("result", false);
}

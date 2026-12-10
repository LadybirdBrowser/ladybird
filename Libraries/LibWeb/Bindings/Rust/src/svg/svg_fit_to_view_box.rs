/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of the SVGFitToViewBox mixin, https://svgwg.org/svg2-draft/types.html#InterfaceSVGFitToViewBox

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::svg::svg_animated_preserve_aspect_ratio::SVGAnimatedPreserveAspectRatio;
use crate::svg::svg_animated_rect::SVGAnimatedRect;

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGFitToViewBox__viewBox
pub(crate) fn view_box(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedRect>> {
    // The viewBox IDL attribute reflects the ‘viewBox’ content attribute.
    Ok(SVGAnimatedRect::reflect_view_box(this))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGFitToViewBox__preserveAspectRatio
pub(crate) fn preserve_aspect_ratio(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
) -> WebIdlResult<Ref<SVGAnimatedPreserveAspectRatio>> {
    // The preserveAspectRatio IDL attribute reflects the ‘preserveAspectRatio’ content attribute.
    Ok(SVGAnimatedPreserveAspectRatio::reflect(this))
}

/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGeometryElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGeometryElement

use libweb_rust::dom::svg_geometry_element::{
    svg_geometry_element_fill_contains, svg_geometry_element_point_at_length, svg_geometry_element_stroke_contains,
    svg_geometry_element_total_length,
};

use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dictionaries::DOMPointInit;
use crate::geometry::dom_point::DOMPoint;
use crate::svg::svg_animated_number::SVGAnimatedNumber;

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__pathLength
pub(crate) fn path_length(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedNumber>> {
    Ok(SVGAnimatedNumber::reflect(this, "pathLength", 0.0, None))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__isPointInFill
pub(crate) fn is_point_in_fill(this: &DomNode, cx: &BrandedCallContext<'_>, point: DOMPointInit) -> WebIdlResult<bool> {
    // The isPointInFill method, when invoked, must return true if the point given by point passed to the method, in
    // the coordinate space of an element, is inside the intended path as determined by the winding rule indicated by
    // the fill-rule property of an element; and must return false otherwise. Open subpaths must be implicitly closed
    // when computing the area inside the path, without affecting the actual subpaths. Points on the path itself must be
    // considered to be inside the path.
    // NB: svg_geometry_element_fill_contains() closes open subpaths and counts points on the path as inside.

    // The returned value is independent of any visual CSS property but fill-rule
    // If either of the x or y properties on point are infinite or NaN, then the method must return false.
    if !point.x.is_finite() || !point.y.is_finite() {
        return Ok(false);
    }

    // If current element is a non-rendered element, and the UA is not able to compute the geometry of the element,
    // then throw an InvalidStateError.
    svg_geometry_element_fill_contains(cx, this.cell(), point.x as f32, point.y as f32)
        .ok_or_else(|| Exception::dom("InvalidStateError", "The element's geometry cannot be computed"))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__isPointInStroke
pub(crate) fn is_point_in_stroke(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    point: DOMPointInit,
) -> WebIdlResult<bool> {
    // The isPointInStroke method, when invoked, must return true if the point given by point passed to the method, in
    // the coordinate space of an element, is in or on the outline path of an applied stroke on an element; and must
    // return false otherwise.
    // The outline path must take the stroke properties stroke-width, stroke-linecap, stroke-linejoin,
    // stroke-miterlimit, stroke-dasharray, stroke-dashoffset and vector-effect of an element into account. See sections
    // Computing the shape of the stroke and Vector effects for details.
    // The returned value is independent of any visual CSS property but the listed stroke properties.
    // If either of the x or y properties on point are infinite or NaN, then the method must return false.
    if !point.x.is_finite() || !point.y.is_finite() {
        return Ok(false);
    }

    // If current element is a non-rendered element, and the UA is not able to compute the geometry of the element,
    // then throw an InvalidStateError.
    svg_geometry_element_stroke_contains(cx, this.cell(), point.x as f32, point.y as f32)
        .ok_or_else(|| Exception::dom("InvalidStateError", "The element's geometry cannot be computed"))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__getTotalLength
pub(crate) fn get_total_length(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    // When getTotalLength() is called, the user agent's computed value for the total length of the path, in user units,
    // is returned.
    // FIXME: If current element is a non-rendered element, and the UA is not able to compute the total length of the
    //        path, then throw an InvalidStateError.
    // The user agent's computed path length does not take the ‘pathLength’ attribute into account.
    Ok(svg_geometry_element_total_length(cx, this.cell()).unwrap_or(0.0))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGeometryElement__getPointAtLength
pub(crate) fn get_point_at_length(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    distance: f32,
) -> WebIdlResult<Ref<DOMPoint>> {
    // When getPointAtLength(distance) is called, the following steps are run:
    // 1. If current element is a non-rendered element, and the UA is not able to compute the total length of the path,
    //    then throw an InvalidStateError.
    // AD-HOC: Like other engines, throw for an empty path whether or not the element is rendered.
    // 2. Let length be the user agent's computed value for the total length of the path, in user units. As with
    //    getTotalLength, this does not take into account the ‘pathLength’ attribute.
    // 3. Clamp distance to [0, length].
    // 4. Let (x, y) be the point on the path at distance distance.
    // NB: svg_geometry_element_point_at_length() clamps the distance to the ends of the path.
    let Some((x, y)) = svg_geometry_element_point_at_length(cx, this.cell(), distance) else {
        return Err(Exception::dom("InvalidStateError", "The element's path is empty"));
    };

    // 5. Return a newly created, detached DOMPoint object representing the point (x, y).
    Ok(allocate(cx.vm(), |_| {
        DOMPoint::new(f64::from(x), f64::from(y), 0.0, 1.0)
    }))
}

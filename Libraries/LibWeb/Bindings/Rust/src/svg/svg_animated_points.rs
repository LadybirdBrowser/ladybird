/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGAnimatedPoints, https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGAnimatedPoints

use core::ffi::c_void;
use core::ptr::null_mut;

use ak::Utf16FlyString;

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::element::CppElement;
use crate::svg::svg_point_list::SVGPointList;

/// The lists of SVGAnimatedPoints, as SVGPointList.h numbers them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum PointsList {
    Points = 0,
    AnimatedPoints = 1,
}

/// The elements that have the members of SVGAnimatedPoints, as SVGPointList.cpp numbers them.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(crate) enum AnimatedPointsElement {
    Polyline = 0,
    Polygon = 1,
}

unsafe extern "C" {
    fn web_svg_animated_points_list(
        element: *mut c_void,
        kind: AnimatedPointsElement,
        which: PointsList,
        list_to_keep: *mut c_void,
    ) -> *mut c_void;
}

/// The list that reflects the points attribute of the element. The element keeps the list, so it is the same object
/// each time.
fn points_list(this: &DomNode, cx: &CallContext, kind: AnimatedPointsElement, which: PointsList) -> Ref<SVGPointList> {
    // SAFETY: The node is a live element of the kind, which returns the live cell of the list that it keeps, or null.
    let list = unsafe { web_svg_animated_points_list(this.as_ptr(), kind, which, null_mut()) };
    if !list.is_null() {
        // SAFETY: As above.
        return unsafe { cell_from_abi(list) };
    }
    // SAFETY: The node is a live element.
    let element = unsafe { CppElement::from_raw(this.as_ptr()) };
    let read_only = matches!(which, PointsList::AnimatedPoints);
    let list = SVGPointList::create(cx.vm(), element, Utf16FlyString::from_utf8("points"), read_only);
    // SAFETY: The node is a live element of the kind, which keeps the new list.
    unsafe { web_svg_animated_points_list(this.as_ptr(), kind, which, cell_into_abi(list)) };
    list
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__points
pub(crate) fn points(
    this: &DomNode,
    cx: &mut CallContext,
    kind: AnimatedPointsElement,
) -> WebIdlResult<Ref<SVGPointList>> {
    // On getting points, an SVGPointList object is returned that reflects the base value of the reflected attribute.
    Ok(points_list(this, cx, kind, PointsList::Points))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__animatedPoints
pub(crate) fn animated_points(
    this: &DomNode,
    cx: &mut CallContext,
    kind: AnimatedPointsElement,
) -> WebIdlResult<Ref<SVGPointList>> {
    // On getting animatedPoints, an SVGPointList object is returned that reflects the animated value of the reflected
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    // FIXME: Reflect the animated value once SMIL animation can affect it.
    Ok(points_list(this, cx, kind, PointsList::AnimatedPoints))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGAnimatedPoints, https://svgwg.org/svg2-draft/shapes.html#InterfaceSVGAnimatedPoints

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Vm;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_point_list::SVGPointList;

/// The lists of SVGAnimatedPoints, which number them among the objects that reflect the points attribute.
#[derive(Clone, Copy)]
#[repr(u8)]
enum PointsList {
    Points = 0,
    AnimatedPoints = 1,
}

/// Synchronizes the SVGPointList whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGPointList that it keeps.
    let list = unsafe { cell_from_abi::<SVGPointList>(cell.as_ptr()) };
    SVGPointList::synchronize(&list, Vm::of_this_thread());
}

/// The list that reflects the points attribute of the element. The element keeps the list, so it is the same object
/// each time.
fn points_list(this: &DomNode, which: PointsList) -> Ref<SVGPointList> {
    reflected_object(
        this,
        "points",
        which as u8,
        Some(synchronize_cell),
        |vm, element, reflected_attribute| {
            let read_only = matches!(which, PointsList::AnimatedPoints);
            SVGPointList::create(vm, element, reflected_attribute, read_only)
        },
    )
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__points
pub(crate) fn points(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGPointList>> {
    // On getting points, an SVGPointList object is returned that reflects the base value of the reflected attribute.
    Ok(points_list(this, PointsList::Points))
}

/// https://svgwg.org/svg2-draft/shapes.html#__svg__SVGAnimatedPoints__animatedPoints
pub(crate) fn animated_points(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGPointList>> {
    // On getting animatedPoints, an SVGPointList object is returned that reflects the animated value of the reflected
    // attribute.
    // NB: List interface objects reflected through the animVal IDL attribute are always read only.
    // FIXME: Reflect the animated value once SMIL animation can affect it.
    Ok(points_list(this, PointsList::AnimatedPoints))
}

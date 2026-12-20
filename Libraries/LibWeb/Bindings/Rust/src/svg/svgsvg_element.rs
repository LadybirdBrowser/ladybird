/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGSVGElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/struct.html#InterfaceSVGSVGElement

use libweb_rust::dom::bindings::Collection;
use libweb_rust::svg_animation;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, allocate, upcast, wrap};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node_list::NodeList;
use crate::geometry::dictionaries::DOMMatrix2DInit;
use crate::geometry::dom_matrix::DOMMatrix;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::dom_point::DOMPoint;
use crate::geometry::dom_point_read_only::DOMPointReadOnly;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::dom_rect_read_only::AnyDOMRectReadOnly;
use crate::geometry::matrix::Matrix4;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_angle::{self, SVGAngle};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue, SVGLength};
use crate::svg::svg_number::SVGNumber;
use crate::svg::svg_transform::{self, SVGTransform};
use crate::svg::svg_transform_list;

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
pub(crate) fn current_translate(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMPointReadOnly>> {
    // On getting currentTranslate, the SVGSVGElement object's current translate point object is returned.
    // NB: The element keeps the point with the objects of its reflecting IDL attributes, under the name of this one.
    // NB: The point is a DOMPoint, whose coordinates can be set to pan the content of an outermost svg element.
    let point: Ref<DOMPoint> = reflected_object(this, "currentTranslate", 0, None, |vm, element, _| {
        allocate(vm, |_| DOMPoint::new_current_translate(element))
    });
    // NB: Wrapping the point as a DOMPoint first gives it the wrapper the DOMPointReadOnly it is returned as finds.
    wrap(cx, point);
    Ok(upcast(point))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGNumber
pub(crate) fn create_svg_number(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGNumber>> {
    // A new, detached SVGNumber object whose value is 0.
    Ok(SVGNumber::create(cx.vm(), 0.0))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGLength
pub(crate) fn create_svg_length(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGLength>> {
    // A new, detached SVGLength object whose value is the unitless <number> 0.
    Ok(SVGLength::create_detached_number(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGAngle
pub(crate) fn create_svg_angle(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAngle>> {
    // A new, detached SVGAngle object whose value is the unitless <number> 0.
    Ok(svg_angle::create_detached(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGPoint
pub(crate) fn create_svg_point(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMPoint>> {
    // A new, detached DOMPoint object whose coordinates are all 0.
    Ok(allocate(cx.vm(), |_| DOMPoint::new(0.0, 0.0, 0.0, 1.0)))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGMatrix
pub(crate) fn create_svg_matrix(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMMatrix>> {
    // A new, detached DOMMatrix object representing the identity matrix.
    Ok(allocate(cx.vm(), |_| {
        DOMMatrix::from_read_only(DOMMatrixReadOnly::new(Matrix4::identity(), true))
    }))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGRect
pub(crate) fn create_svg_rect(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMRect>> {
    // A new, DOMRect object whose x, y, width and height are all 0.
    Ok(allocate(cx.vm(), |_| DOMRect::new(0.0, 0.0, 0.0, 0.0)))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGTransform
pub(crate) fn create_svg_transform(_: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGTransform>> {
    // A new, detached SVGTransform object whose value is matrix(1, 0, 0, 1, 0, 0).
    Ok(svg_transform::create_detached(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGTransformFromMatrix
pub(crate) fn create_svg_transform_from_matrix(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    matrix: DOMMatrix2DInit,
) -> WebIdlResult<Ref<SVGTransform>> {
    // Its behavior is the same as the createSVGTransformFromMatrix method on SVGTransformList.
    svg_transform_list::create_svg_transform_from_matrix(cx.vm(), &matrix)
}

pub(crate) use crate::dom::node::get_element_by_id;
pub(crate) use crate::svg::svg_fit_to_view_box::{preserve_aspect_ratio, view_box};

fn empty_node_list(cx: &BrandedCallContext<'_>) -> Ref<NodeList> {
    // SAFETY: There are no nodes, and a call context is only made on the main thread.
    allocate(cx.vm(), |_| {
        NodeList::new(unsafe { Collection::new_static(core::iter::empty()) })
    })
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
pub(crate) fn current_scale(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    // FIXME: Implement the current scale of the outermost svg element.
    Ok(1.0)
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
pub(crate) fn set_current_scale(_: &DomNode, _: &BrandedCallContext<'_>, _: f32) -> WebIdlResult<()> {
    // FIXME: Implement the current scale of the outermost svg element.
    Ok(())
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__getIntersectionList
pub(crate) fn get_intersection_list(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    _: AnyDOMRectReadOnly,
    _: Option<DomNode>,
) -> WebIdlResult<Ref<NodeList>> {
    // FIXME: Implement the intersection list.
    Ok(empty_node_list(cx))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__getEnclosureList
pub(crate) fn get_enclosure_list(
    _: &DomNode,
    cx: &BrandedCallContext<'_>,
    _: AnyDOMRectReadOnly,
    _: Option<DomNode>,
) -> WebIdlResult<Ref<NodeList>> {
    // FIXME: Implement the enclosure list.
    Ok(empty_node_list(cx))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__checkIntersection
pub(crate) fn check_intersection(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    _: DomNode,
    _: AnyDOMRectReadOnly,
) -> WebIdlResult<bool> {
    // FIXME: Check whether the element intersects with the rectangle.
    Ok(false)
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__checkEnclosure
pub(crate) fn check_enclosure(
    _: &DomNode,
    _: &BrandedCallContext<'_>,
    _: DomNode,
    _: AnyDOMRectReadOnly,
) -> WebIdlResult<bool> {
    // FIXME: Check whether the rectangle encloses the element.
    Ok(false)
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__deselectAll
pub(crate) fn deselect_all(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    // This is equivalent to calling document.getSelection().removeAllRanges() on the document that this ‘svg’ element
    // is in.
    let document = crate::dom::node::owner_document(this, cx)?.expect("an svg element has a node document");
    if let Some(selection) = crate::dom::document::get_selection(&document, cx)? {
        crate::selection::selection::Selection::remove_all_ranges(&selection, cx)?;
    }
    Ok(())
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__suspendRedraw
pub(crate) fn suspend_redraw(_: &DomNode, _: &BrandedCallContext<'_>, _: u32) -> WebIdlResult<u32> {
    // When the suspendRedraw method is called, it must return 1.
    Ok(1)
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__unsuspendRedraw
pub(crate) fn unsuspend_redraw(_: &DomNode, _: &BrandedCallContext<'_>, _: u32) -> WebIdlResult<()> {
    Ok(())
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__unsuspendRedrawAll
pub(crate) fn unsuspend_redraw_all(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    Ok(())
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__forceRedraw
pub(crate) fn force_redraw(_: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__pauseAnimations
pub(crate) fn pause_animations(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    svg_animation::pause_animations(cx, this.cell());
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__unpauseAnimations
pub(crate) fn unpause_animations(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    svg_animation::unpause_animations(cx, this.cell());
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__animationsPaused
pub(crate) fn animations_paused(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(svg_animation::animations_paused(cx, this.cell()))
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__getCurrentTime
pub(crate) fn get_current_time(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    Ok(svg_animation::svg_current_time(cx, this.cell()))
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__setCurrentTime
pub(crate) fn set_current_time(this: &DomNode, cx: &BrandedCallContext<'_>, seconds: f32) -> WebIdlResult<()> {
    svg_animation::set_current_time(cx, this.cell(), seconds);
    Ok(())
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::Number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::Number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::Percentage(100.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::Percentage(100.0),
    ))
}

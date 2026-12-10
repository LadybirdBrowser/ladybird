/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGSVGElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/struct.html#InterfaceSVGSVGElement

use core::ffi::c_void;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{DomNode, wrapped_cpp_object};
use crate::bindings::interface::{Ref, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dictionaries::DOMMatrix2DInit;
use crate::geometry::dom_matrix::DOMMatrix;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::dom_point::DOMPoint;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::dom_rect_read_only::AnyDOMRectReadOnly;
use crate::geometry::matrix::Matrix4;
use crate::svg::svg_angle::{self, SVGAngle};
use crate::svg::svg_animated_length::SVGAnimatedLength;
use crate::svg::svg_length::{Directionality, LengthValue, SVGLength};
use crate::svg::svg_number::SVGNumber;
use crate::svg::svg_transform::{self, SVGTransform};
use crate::svg::svg_transform_list;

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

#[derive(Clone, Copy)]
#[repr(u8)]
enum SVGSVGElementNodeList {
    Intersection = 0,
    Enclosure = 1,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum SVGSVGElementBoolean {
    CheckIntersection = 0,
    CheckEnclosure = 1,
    AnimationsPaused = 2,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum SVGSVGElementNumber {
    CurrentScale = 0,
    CurrentTime = 1,
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum SVGSVGElementSteps {
    SetCurrentScale = 0,
    DeselectAll = 1,
    PauseAnimations = 2,
    UnpauseAnimations = 3,
    SetCurrentTime = 4,
}

unsafe extern "C" {
    fn web_svg_svg_element_node_list(element: *mut c_void, which: SVGSVGElementNodeList) -> *mut c_void;
    fn web_svg_svg_element_boolean(element: *mut c_void, which: SVGSVGElementBoolean) -> bool;
    fn web_svg_svg_element_number(element: *mut c_void, which: SVGSVGElementNumber) -> f32;
    fn web_svg_svg_element_steps(element: *mut c_void, which: SVGSVGElementSteps, value: f32);
}

fn node_list(this: &DomNode, cx: &BrandedCallContext<'_>, which: SVGSVGElementNodeList) -> CppInterface {
    // SAFETY: The node is a live svg element, and LibWeb returns a live NodeList.
    unsafe { wrapped_cpp_object(cx, web_svg_svg_element_node_list(this.as_ptr(), which)) }
        .expect("the svg element returns a NodeList")
}

fn boolean(this: &DomNode, which: SVGSVGElementBoolean) -> bool {
    // SAFETY: The node is a live svg element.
    unsafe { web_svg_svg_element_boolean(this.as_ptr(), which) }
}

fn number(this: &DomNode, which: SVGSVGElementNumber) -> f32 {
    // SAFETY: The node is a live svg element.
    unsafe { web_svg_svg_element_number(this.as_ptr(), which) }
}

fn steps(this: &DomNode, which: SVGSVGElementSteps, value: f32) {
    // SAFETY: The node is a live svg element.
    unsafe { web_svg_svg_element_steps(this.as_ptr(), which, value) }
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
pub(crate) fn current_scale(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    Ok(number(this, SVGSVGElementNumber::CurrentScale))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentScale
pub(crate) fn set_current_scale(this: &DomNode, _: &BrandedCallContext<'_>, value: f32) -> WebIdlResult<()> {
    steps(this, SVGSVGElementSteps::SetCurrentScale, value);
    Ok(())
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__getIntersectionList
pub(crate) fn get_intersection_list(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    _: AnyDOMRectReadOnly,
    _: Option<DomNode>,
) -> WebIdlResult<CppInterface> {
    Ok(node_list(this, cx, SVGSVGElementNodeList::Intersection))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__getEnclosureList
pub(crate) fn get_enclosure_list(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    _: AnyDOMRectReadOnly,
    _: Option<DomNode>,
) -> WebIdlResult<CppInterface> {
    Ok(node_list(this, cx, SVGSVGElementNodeList::Enclosure))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__checkIntersection
pub(crate) fn check_intersection(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    _: DomNode,
    _: AnyDOMRectReadOnly,
) -> WebIdlResult<bool> {
    Ok(boolean(this, SVGSVGElementBoolean::CheckIntersection))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__checkEnclosure
pub(crate) fn check_enclosure(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    _: DomNode,
    _: AnyDOMRectReadOnly,
) -> WebIdlResult<bool> {
    Ok(boolean(this, SVGSVGElementBoolean::CheckEnclosure))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__deselectAll
pub(crate) fn deselect_all(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, SVGSVGElementSteps::DeselectAll, 0.0);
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
pub(crate) fn pause_animations(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, SVGSVGElementSteps::PauseAnimations, 0.0);
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__unpauseAnimations
pub(crate) fn unpause_animations(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
    steps(this, SVGSVGElementSteps::UnpauseAnimations, 0.0);
    Ok(())
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__animationsPaused
pub(crate) fn animations_paused(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
    Ok(boolean(this, SVGSVGElementBoolean::AnimationsPaused))
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__getCurrentTime
pub(crate) fn get_current_time(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
    Ok(number(this, SVGSVGElementNumber::CurrentTime))
}

// https://svgwg.org/specs/animations/#__svg__SVGSVGElement__setCurrentTime
pub(crate) fn set_current_time(this: &DomNode, _: &BrandedCallContext<'_>, seconds: f32) -> WebIdlResult<()> {
    steps(this, SVGSVGElementSteps::SetCurrentTime, seconds);
    Ok(())
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__x
pub(crate) fn x(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "x",
        Directionality::Horizontal,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__y
pub(crate) fn y(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "y",
        Directionality::Vertical,
        LengthValue::number(0.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__width
pub(crate) fn width(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "width",
        Directionality::Horizontal,
        LengthValue::percentage(100.0),
    ))
}

/// https://w3c.github.io/svgwg/svg2-draft/struct.html#__svg__SVGSVGElement__height
pub(crate) fn height(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedLength>> {
    Ok(SVGAnimatedLength::reflect(
        this,
        "height",
        Directionality::Vertical,
        LengthValue::percentage(100.0),
    ))
}

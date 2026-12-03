/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGSVGElement that are implemented in Rust, those that create detached objects,
//! https://svgwg.org/svg2-draft/struct.html#InterfaceSVGSVGElement

use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, allocate};
use crate::bindings::{CallContext, WebIdlResult};
use crate::geometry::dictionaries::DOMMatrix2DInit;
use crate::geometry::dom_matrix::DOMMatrix;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::dom_point::DOMPoint;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::matrix::Matrix4;
use crate::svg::svg_angle::{self, SVGAngle};
use crate::svg::svg_length::SVGLength;
use crate::svg::svg_number::SVGNumber;
use crate::svg::svg_transform::{self, SVGTransform};
use crate::svg::svg_transform_list;

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGNumber
pub(crate) fn create_svg_number(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGNumber>> {
    // A new, detached SVGNumber object whose value is 0.
    Ok(SVGNumber::create(cx.vm(), 0.0))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGLength
pub(crate) fn create_svg_length(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGLength>> {
    // A new, detached SVGLength object whose value is the unitless <number> 0.
    Ok(SVGLength::create_detached_number(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGAngle
pub(crate) fn create_svg_angle(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGAngle>> {
    // A new, detached SVGAngle object whose value is the unitless <number> 0.
    Ok(svg_angle::create_detached(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGPoint
pub(crate) fn create_svg_point(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<DOMPoint>> {
    // A new, detached DOMPoint object whose coordinates are all 0.
    Ok(allocate(cx.vm(), |_| DOMPoint::new(0.0, 0.0, 0.0, 1.0)))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGMatrix
pub(crate) fn create_svg_matrix(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<DOMMatrix>> {
    // A new, detached DOMMatrix object representing the identity matrix.
    Ok(allocate(cx.vm(), |_| {
        DOMMatrix::from_read_only(DOMMatrixReadOnly::new(Matrix4::identity(), true))
    }))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGRect
pub(crate) fn create_svg_rect(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<DOMRect>> {
    // A new, DOMRect object whose x, y, width and height are all 0.
    Ok(allocate(cx.vm(), |_| DOMRect::new(0.0, 0.0, 0.0, 0.0)))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGTransform
pub(crate) fn create_svg_transform(_: &DomNode, cx: &mut CallContext) -> WebIdlResult<Ref<SVGTransform>> {
    // A new, detached SVGTransform object whose value is matrix(1, 0, 0, 1, 0, 0).
    Ok(svg_transform::create_detached(cx.vm()))
}

// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__createSVGTransformFromMatrix
pub(crate) fn create_svg_transform_from_matrix(
    _: &DomNode,
    cx: &mut CallContext,
    matrix: DOMMatrix2DInit,
) -> WebIdlResult<Ref<SVGTransform>> {
    // Its behavior is the same as the createSVGTransformFromMatrix method on SVGTransformList.
    svg_transform_list::create_svg_transform_from_matrix(cx.vm(), &matrix)
}

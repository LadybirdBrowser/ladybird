/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of SVGGraphicsElement that are implemented in Rust,
//! https://svgwg.org/svg2-draft/types.html#InterfaceSVGGraphicsElement

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Vm;
use libweb_rust::dom::svg_graphics_element::{
    BoundingBox, svg_graphics_element_get_b_box, svg_graphics_element_get_ctm, svg_graphics_element_get_screen_ctm,
};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, dom_exception};
use crate::bindings::interface::{Ref, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::geometry::dom_matrix::DOMMatrix;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::dom_rect::DOMRect;
use crate::geometry::matrix::{ColumnMajor, Matrix4};
use crate::svg::reflection::reflected_object;
use crate::svg::svg_animated_transform_list::SVGAnimatedTransformList;
use crate::svg::svg_string_list::{SVGStringList, Separator};

/// Synchronizes the SVGStringList whose cell starts at `cell` with its reflected attribute.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGStringList that it keeps.
    let list = unsafe { cell_from_abi::<SVGStringList>(cell.as_ptr()) };
    list.synchronize(Vm::of_this_thread());
}

/// The list that reflects the content attribute of the element, whose strings are separated as `separator` says. The
/// element keeps the list, so it is the same object each time.
fn tests_list(this: &DomNode, attribute: &'static str, separator: Separator) -> Ref<SVGStringList> {
    reflected_object(
        this,
        attribute,
        0,
        Some(synchronize_cell),
        |vm, element, reflected_attribute| SVGStringList::create(vm, element, reflected_attribute, separator),
    )
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__transform
pub(crate) fn transform(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGAnimatedTransformList>> {
    // The transform IDL attribute reflects the computed value of the transform property and its corresponding
    // ‘transform’ presentation attribute.
    // FIXME: Reflect the computed value of the transform property rather than only the presentation attribute.
    Ok(SVGAnimatedTransformList::reflect(this, "transform"))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__requiredExtensions
pub(crate) fn required_extensions(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGStringList>> {
    // The requiredExtensions IDL attribute reflects the ‘requiredExtensions’ content attribute.
    // NB: The attribute's value is a set of space-separated tokens.
    Ok(tests_list(this, "requiredExtensions", Separator::Whitespace))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGTests__systemLanguage
pub(crate) fn system_language(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGStringList>> {
    // The systemLanguage IDL attribute reflects the ‘systemLanguage’ content attribute.
    // NB: The attribute's value is a set of comma-separated tokens.
    Ok(tests_list(this, "systemLanguage", Separator::Comma))
}

/// https://svgwg.org/svg2-draft/types.html#dictdef-svgboundingboxoptions
#[expect(dead_code, reason = "the bounding box does not leave out any of its parts yet")]
pub(crate) struct SVGBoundingBoxOptions {
    pub(crate) fill: bool,
    pub(crate) stroke: bool,
    pub(crate) markers: bool,
    pub(crate) clipped: bool,
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getBBox
pub(crate) fn get_b_box(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    _options: SVGBoundingBoxOptions,
) -> WebIdlResult<Ref<DOMRect>> {
    // The getBBox method is used to compute the bounding box of the current element.  When the getBBox(options) method
    // is called, the bounding box algorithm is invoked for the current element, with fill, stroke, markers and clipped
    // members of the options dictionary argument used to control which parts of the element are included in the
    // bounding box, using the element's user coordinate system as the coordinate system to return the bounding box in.
    // A newly created DOMRect object that defines the computed bounding box is returned.
    // If the element's geometric attributes are missing or have invalid values (e.g. negative width or height), such
    // that the element is not rendered, then a DOMRect with x, y, width and height all set to 0 is returned.
    // SAFETY: The element is a live SVG graphics element, and the bindings run on the main thread.
    match unsafe { svg_graphics_element_get_b_box(this.cell()) } {
        BoundingBox::Rect(rect) => Ok(allocate(cx.vm(), |_| {
            DOMRect::new(
                f64::from(rect.x),
                f64::from(rect.y),
                f64::from(rect.width),
                f64::from(rect.height),
            )
        })),
        BoundingBox::NotComputable => Err(dom_exception(
            "InvalidStateError",
            "Element is not rendered and geometry is not computable",
        )),
    }
}

/// A newly created, detached DOMMatrix object that represents the same matrix as `transform`, which is 2D.
fn dom_matrix(cx: &BrandedCallContext<'_>, transform: libgfx_rust::AffineTransform) -> Ref<DOMMatrix> {
    let [a, b, c, d, e, f] = transform.values.map(f64::from);
    let matrix = Matrix4::from_column_major([a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0]);
    allocate(cx.vm(), |_| {
        DOMMatrix::from_read_only(DOMMatrixReadOnly::new(matrix, true))
    })
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getCTM
pub(crate) fn get_ctm(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMMatrix>>> {
    // SAFETY: The element is a live SVG graphics element, and the bindings run on the main thread.
    let ctm = unsafe { svg_graphics_element_get_ctm(this.cell()) };
    Ok(ctm.map(|ctm| dom_matrix(cx, ctm)))
}

/// https://svgwg.org/svg2-draft/types.html#__svg__SVGGraphicsElement__getScreenCTM
pub(crate) fn get_screen_ctm(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMMatrix>>> {
    // SAFETY: The element is a live SVG graphics element, and the bindings run on the main thread.
    let ctm = unsafe { svg_graphics_element_get_screen_ctm(this.cell()) };
    Ok(ctm.map(|ctm| dom_matrix(cx, ctm)))
}

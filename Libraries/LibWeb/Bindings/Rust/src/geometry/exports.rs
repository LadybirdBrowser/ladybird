/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWeb's C++ creates the geometry objects that it returns to script, and reads the matrices
//! of SVG, which the headers in Libraries/LibWeb/Geometry declare. A cell is the cell of an object of the interface
//! that the name of the function says; a DOMMatrixReadOnly cell can be that of a DOMMatrix.

use core::ffi::c_void;

use libjs_rust::api::{MarkedVec, Vm};

use super::dom_matrix::DOMMatrix;
use super::dom_matrix_read_only::DOMMatrixReadOnly;
use super::dom_point::DOMPoint;
use super::dom_point_read_only::DOMPointReadOnly;
use super::dom_rect::DOMRect;
use super::dom_rect_list::DOMRectList;
use super::dom_rect_read_only::DOMRectReadOnly;
use super::matrix::{ColumnMajor, Matrix4};
use crate::bindings::interface::{Inherits, InterfaceCell, allocate, cell_into_abi};

/// The matrix of a DOMMatrixReadOnly or a DOMMatrix whose cell C++ lends.
fn matrix_from_abi(cell: &InterfaceCell) -> &DOMMatrixReadOnly {
    if let Some(matrix) = cell.implementation_if::<DOMMatrixReadOnly>() {
        return matrix;
    }
    cell.implementation::<DOMMatrix>().parent()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_point_read_only_create(x: f64, y: f64, z: f64, w: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| DOMPointReadOnly::new(x, y, z, w)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_point_create(x: f64, y: f64, z: f64, w: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| DOMPoint::new(x, y, z, w)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_rect_read_only_create(x: f64, y: f64, width: f64, height: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| DOMRectReadOnly::new(x, y, width, height)))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_rect_create(x: f64, y: f64, width: f64, height: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| DOMRect::new(x, y, width, height)))
}

/// Sets the x coordinate, y coordinate, width dimension and height dimension of the rectangle.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_rect_set(rect: &InterfaceCell, x: f64, y: f64, width: f64, height: f64) {
    rect.implementation::<DOMRect>().set(x, y, width, height);
}

/// A new DOMRectList of new DOMRects, whose x, y, width and height are the groups of four values of `rects`.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_rect_list_create(rects: ak::Span<'_, [f64; 4]>) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // NB: Creating a rectangle can collect, so the rectangles created before it are kept in a MarkedVec until the
    //     list holds them.
    let created = MarkedVec::with_capacity(vm, rects.as_slice().len());
    for &[x, y, width, height] in rects.as_slice() {
        created.push(allocate(vm, |_| DOMRect::new(x, y, width, height)));
    }
    cell_into_abi(allocate(vm, |defer_gc| DOMRectList::new(defer_gc, &created.values())))
}

/// A new DOMMatrix whose elements m11, m12, m13, m14, m21, ..., m44 are the values, in that order.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_matrix_create(elements: &[f64; 16], is_2d: bool) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let matrix = DOMMatrixReadOnly::new(Matrix4::from_column_major(*elements), is_2d);
    cell_into_abi(allocate(vm, |_| DOMMatrix::from_read_only(matrix)))
}

/// Stores the elements m11, m12, m13, m14, m21, ..., m44 of the matrix, in that order.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_matrix_read_only_elements(matrix: &InterfaceCell, out_elements: &mut [f64; 16]) {
    *out_elements = matrix_from_abi(matrix).matrix().to_column_major();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_matrix_read_only_is_2d(matrix: &InterfaceCell) -> bool {
    matrix_from_abi(matrix).is_2d()
}

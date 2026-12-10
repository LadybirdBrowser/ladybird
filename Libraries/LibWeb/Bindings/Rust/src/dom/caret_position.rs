/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CaretPosition, https://drafts.csswg.org/cssom-view/#caretposition

use core::ffi::c_void;

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::{CppCell, vm_of_cell};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::geometry::dom_rect::DOMRect;

/// The rectangle of a caret, as CaretPosition.cpp gives it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CaretRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

const _: () = assert!(
    size_of::<CaretRect>() == 16
        && core::mem::offset_of!(CaretRect, x) == 0
        && core::mem::offset_of!(CaretRect, y) == 4
        && core::mem::offset_of!(CaretRect, width) == 8
        && core::mem::offset_of!(CaretRect, height) == 12
);

// https://drafts.csswg.org/cssom-view/#caretposition
#[derive(Trace)]
pub(crate) struct CaretPosition {
    offset_node: CppCell,
    #[gc(untraced)]
    offset: u32,
    #[gc(untraced)]
    client_rect: Option<CaretRect>,
}

impl Wrappable for CaretPosition {}

impl CaretPosition {
    // https://drafts.csswg.org/cssom-view/#dom-caretposition-offsetnode
    pub(crate) fn offset_node(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<CppInterface> {
        Ok(wrap_cpp_cell(cx, &self.offset_node))
    }

    // https://drafts.csswg.org/cssom-view/#dom-caretposition-offset
    pub(crate) fn offset(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.offset)
    }

    // https://drafts.csswg.org/cssom-view/#dom-caretposition-getclientrect
    pub(crate) fn get_client_rect(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<DOMRect>>> {
        Ok(self.client_rect.map(|rect| {
            allocate(cx.vm(), |_| {
                DOMRect::new(
                    f64::from(rect.x),
                    f64::from(rect.y),
                    f64::from(rect.width),
                    f64::from(rect.height),
                )
            })
        }))
    }
}

/// A new CaretPosition of the node and offset, with the rectangle at `client_rect` if it is not null.
///
/// # Safety
///
/// `offset_node` must be a live Node, and `client_rect` null or valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_caret_position_create(
    offset_node: *mut c_void,
    offset: u32,
    client_rect: *const CaretRect,
) -> *mut c_void {
    // SAFETY: The caller passes a live node.
    let vm = unsafe { vm_of_cell(offset_node) };
    // SAFETY: The caller passes a live node, and a valid rectangle or null.
    let (offset_node, client_rect) = unsafe { (CppCell::from_raw(offset_node), client_rect.as_ref().copied()) };
    cell_into_abi(allocate(vm, |_| CaretPosition {
        offset_node,
        offset,
        client_rect,
    }))
}

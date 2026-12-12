/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CaretPosition, https://drafts.csswg.org/cssom-view/#caretposition

use libjs_rust::api::{Trace, Vm};
use libweb_rust::dom::cssom_view::ClientRect;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::geometry::dom_rect::DOMRect;

/// The rectangle of a caret.
#[derive(Clone, Copy)]
struct CaretRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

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

/// A new CaretPosition of the node and offset, with the rectangle `client_rect`, if any.
pub(crate) fn create(
    vm: &Vm,
    offset_node: &NodeCell,
    offset: u32,
    client_rect: Option<ClientRect>,
) -> Ref<CaretPosition> {
    // SAFETY: The node is live.
    let offset_node = unsafe { CppCell::from_raw(core::ptr::from_ref(offset_node).cast_mut().cast()) };
    allocate(vm, |_| CaretPosition {
        offset_node,
        offset,
        client_rect: client_rect.map(|rect| CaretRect {
            x: rect.x as f32,
            y: rect.y as f32,
            width: rect.width as f32,
            height: rect.height as f32,
        }),
    })
}

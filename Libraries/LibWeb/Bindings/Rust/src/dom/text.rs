/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Text that are implemented in Rust, https://dom.spec.whatwg.org/#interface-text

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use libweb_rust::dom::bindings::SplitTextError;

pub(crate) use super::document_or_shadow_root::assigned_slot;
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, current_global_object_associated_document, dom_exception};
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-text-text
pub(crate) fn construct(cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    // The new Text(data) constructor steps are to set this's data to data and this's node document to current
    // global object's associated Document.
    let document = current_global_object_associated_document(cx);
    // SAFETY: The node is wrapped before anything calls into C++.
    let node = unsafe { dom_bindings::create_text_node(cx, document.cell(), data) };
    // SAFETY: The new node is live, and is held on the stack from here on.
    Ok(unsafe { DomNode::from_cell(node) })
}

/// https://dom.spec.whatwg.org/#dom-text-splittext
#[inline(always)]
pub(crate) fn split_text(this: &DomNode, cx: &BrandedCallContext<'_>, offset: u32) -> WebIdlResult<DomNode> {
    // The splitText(offset) method steps are to split this with offset offset.
    // SAFETY: The node is wrapped before anything calls into C++.
    match unsafe { dom_bindings::split_text(cx, this.cell(), offset as usize) } {
        // SAFETY: The new node is live, and is held on the stack from here on.
        Ok(new_node) => Ok(unsafe { DomNode::from_cell(new_node) }),
        Err(SplitTextError::OffsetIsGreaterThanLength) => {
            Err(dom_exception("IndexSizeError", "Split offset is greater than length"))
        }
        Err(SplitTextError::ReplacementOffsetOutOfRange) => {
            Err(dom_exception("IndexSizeError", "Replacement offset out of range."))
        }
    }
}

/// https://dom.spec.whatwg.org/#dom-text-wholetext
pub(crate) fn whole_text(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    Ok(dom_bindings::whole_text(cx, this.cell()))
}

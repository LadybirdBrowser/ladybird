/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Comment that are implemented in Rust, https://dom.spec.whatwg.org/#interface-comment

use ak::Utf16String;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, current_global_object_associated_document};
use crate::bindings::world::BrandedCallContext;

/// https://dom.spec.whatwg.org/#dom-comment-comment
pub(crate) fn construct(cx: &BrandedCallContext<'_>, data: Utf16String) -> WebIdlResult<DomNode> {
    // The new Comment(data) constructor steps are to set this's data to data and this's node document to current
    // global object's associated Document.
    let document = current_global_object_associated_document(cx);
    // SAFETY: The document is live, and the bindings run on the main thread.
    let node = unsafe { dom_bindings::create_comment(document.cell(), data) };
    // SAFETY: The new node is live, and is held on the stack from here on.
    Ok(unsafe { DomNode::from_cell(node) })
}

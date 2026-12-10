/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of DocumentFragment that are implemented in Rust,
//! https://dom.spec.whatwg.org/#interface-documentfragment

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::{DomNode, current_global_object_associated_document};
use crate::bindings::world::BrandedCallContext;

pub(crate) use super::document_or_shadow_root::{children, move_before, query_selector, query_selector_all};
pub(crate) use super::node::{
    append, child_element_count, first_element_child, get_element_by_id, last_element_child, prepend, replace_children,
};

/// https://dom.spec.whatwg.org/#dom-documentfragment-documentfragment
pub(crate) fn construct(cx: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // The new DocumentFragment() constructor steps are to set this's node document to current global object's
    // associated Document.
    let document = current_global_object_associated_document(cx);
    // SAFETY: The document is live, and the bindings run on the main thread.
    let node = unsafe { dom_bindings::create_document_fragment(document.cell()) };
    // SAFETY: The new node is live, and is held on the stack from here on.
    Ok(unsafe { DomNode::from_cell(node) })
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Attr that are implemented in Rust, https://dom.spec.whatwg.org/#interface-attr

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
#[inline(always)]
pub(crate) fn owner_element(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live Attr node, and the bindings run on the main thread.
    let element = unsafe { dom_bindings::attr_owner_element(this.cell()) };
    // SAFETY: An Attr node keeps its element alive.
    Ok(element.map(|element| unsafe { DomNode::from_cell(element) }))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members that the interfaces of the listed form-associated elements share and that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#form-associated-element

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fae-form
pub(crate) fn form(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live listed form-associated element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::form_associated_element_form(this.cell()) }.map(node_of))
}

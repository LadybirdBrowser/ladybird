/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Node that are implemented in Rust, https://dom.spec.whatwg.org/#interface-node

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::dom_node::DomNode;
use crate::bindings::{CallContext, WebIdlResult};

/// https://dom.spec.whatwg.org/#dom-node-nodetype
#[inline(always)]
pub(crate) fn node_type(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u16> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::node_type(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
#[inline(always)]
pub(crate) fn is_connected(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::is_connected(this.cell()) })
}

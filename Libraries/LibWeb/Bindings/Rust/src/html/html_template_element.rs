/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLTemplateElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/scripting.html#htmltemplateelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-template-content
pub(crate) fn content(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
    // SAFETY: The node is a live template element, and the bindings run on the main thread.
    Ok(node_of(unsafe { dom_bindings::template_element_content(this.cell()) }))
}

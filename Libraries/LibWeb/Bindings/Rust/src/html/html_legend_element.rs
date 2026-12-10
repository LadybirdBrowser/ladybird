/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLLegendElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmllegendelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-legend-form
pub(crate) fn form(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live legend element, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::legend_element_form(this.cell()) }.map(node_of))
}

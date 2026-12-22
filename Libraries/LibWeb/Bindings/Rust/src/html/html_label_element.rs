/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLLabelElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/forms.html#htmllabelelement

use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::dom::document_or_shadow_root::{NodeObject, node_object};
use crate::dom::node::node_of;
use crate::dom::node_list::NodeList;

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-control
pub(crate) fn control(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::label_element_control(cx, this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
pub(crate) fn form(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe { dom_bindings::label_element_form(cx, this.cell()) }.map(node_of))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
pub(crate) fn labels(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
    Ok(node_object(this, NodeObject::Labels).expect("the element is labelable"))
}

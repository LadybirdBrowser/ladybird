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
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::collection::new_collection;
use crate::dom::node::node_of;
use crate::dom::node_list::NodeList;

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-control
pub(crate) fn control(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::label_element_control(cx, this.cell()).map(node_of))
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
pub(crate) fn form(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    Ok(dom_bindings::label_element_form(cx, this.cell()).map(node_of))
}

pub(crate) fn labels_of(this: &DomNode, cx: &BrandedCallContext<'_>) -> Option<Ref<NodeList>> {
    // SAFETY: The element is live, and this runs on the main thread.
    let labels = dom_bindings::labels(cx, this.cell(), |recipe| unsafe { new_collection(this.cell(), recipe) })?;
    // SAFETY: The element keeps the cell of the list alive.
    Some(unsafe { cell_from_abi(labels.as_ptr()) })
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
pub(crate) fn labels(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NodeList>> {
    Ok(labels_of(this, cx).expect("the element is labelable"))
}

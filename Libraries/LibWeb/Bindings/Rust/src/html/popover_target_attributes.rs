/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of PopoverTargetAttributes that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/popover.html#popovertargetattributes

use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedElementAttribute};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popovertargetelement
pub(crate) fn popover_target_element(this: &DomNode, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live element that includes PopoverTargetAttributes, and the bindings run on the main thread.
    Ok(
        unsafe { dom_bindings::attr_associated_element(this.cell(), ReflectedElementAttribute::PopoverTarget) }
            .map(node_of),
    )
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popovertargetelement
pub(crate) fn set_popover_target_element(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    value: Option<DomNode>,
) -> WebIdlResult<()> {
    // SAFETY: The nodes are live, the value an element, and the bindings run on the main thread.
    unsafe {
        dom_bindings::set_attr_associated_element(
            this.cell(),
            ReflectedElementAttribute::PopoverTarget,
            value.as_ref().map(DomNode::cell),
        );
    }
    Ok(())
}

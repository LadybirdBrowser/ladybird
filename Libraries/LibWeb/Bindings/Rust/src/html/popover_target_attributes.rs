/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of PopoverTargetAttributes that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/popover.html#popovertargetattributes

use libweb_rust::dom::bindings::{self as dom_bindings, ReflectedElementAttribute, ReflectedTarget};

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popovertargetelement
pub(crate) fn popover_target_element(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is a live element that includes PopoverTargetAttributes, and the bindings run on the main thread.
    // SAFETY: The node is wrapped before anything calls into C++.
    Ok(unsafe {
        dom_bindings::attr_associated_element(
            cx,
            this.cell(),
            ReflectedTarget::Element,
            ReflectedElementAttribute::PopoverTarget,
        )
    }
    .map(node_of))
}

/// https://html.spec.whatwg.org/multipage/popover.html#dom-popovertargetelement
pub(crate) fn set_popover_target_element(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    value: Option<DomNode>,
) -> WebIdlResult<()> {
    {
        dom_bindings::set_attr_associated_element(
            cx,
            this.cell(),
            ReflectedTarget::Element,
            ReflectedElementAttribute::PopoverTarget,
            value.as_ref().map(DomNode::cell),
        );
    }
    Ok(())
}

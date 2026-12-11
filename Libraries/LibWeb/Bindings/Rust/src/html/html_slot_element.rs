/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLSlotElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/scripting.html#htmlslotelement

use libjs_rust::api::MarkedVec;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

/// https://html.spec.whatwg.org/multipage/scripting.html#assignednodesoptions
pub(crate) struct AssignedNodesOptions {
    pub(crate) flatten: bool,
}

/// The nodes that assignedNodes() or assignedElements() returns, where `elements_only` says which.
fn assigned_nodes_of<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    options: AssignedNodesOptions,
    elements_only: bool,
) -> MarkedVec<'vm, DomNode> {
    let nodes = MarkedVec::new(cx.vm());
    // SAFETY: The node is a live slot, the bindings run on the main thread, and pushing to the list does not call into
    //         C++.
    unsafe {
        dom_bindings::slot_element_assigned_nodes(this.cell(), options.flatten, elements_only, |node| {
            nodes.push(node_of(node));
        });
    }
    nodes
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assignednodes
pub(crate) fn assigned_nodes<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    options: AssignedNodesOptions,
) -> WebIdlResult<MarkedVec<'vm, DomNode>> {
    Ok(assigned_nodes_of(this, cx, options, false))
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assignedelements
pub(crate) fn assigned_elements<'vm>(
    this: &DomNode,
    cx: &BrandedCallContext<'vm>,
    options: AssignedNodesOptions,
) -> WebIdlResult<MarkedVec<'vm, DomNode>> {
    Ok(assigned_nodes_of(this, cx, options, true))
}

/// https://html.spec.whatwg.org/multipage/scripting.html#dom-slot-assign
pub(crate) fn assign(
    this: &DomNode,
    _: &BrandedCallContext<'_>,
    nodes: MarkedVec<'_, CppInterface>,
) -> WebIdlResult<()> {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "the wrappers in the arguments keep the nodes alive")
    )]
    let nodes: Vec<DomNode> = nodes
        .values()
        .iter()
        .map(|node| {
            DomNode::of_wrapper(&node.wrapper(), NodeClassId::Node).expect("the arguments are elements and Text nodes")
        })
        .collect();
    let cells: Vec<&NodeCell> = nodes.iter().map(DomNode::cell).collect();
    // SAFETY: The node is a live slot, the nodes stay alive for the call, and the bindings run on the main thread.
    unsafe { dom_bindings::slot_element_assign(this.cell(), &cells) };
    Ok(())
}

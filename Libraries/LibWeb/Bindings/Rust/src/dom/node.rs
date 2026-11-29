/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Node that are implemented in Rust, https://dom.spec.whatwg.org/#interface-node

use libweb_rust::dom::bindings::{self as dom_bindings, TreeLink};
use libweb_rust::dom::node::NodeCell;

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

/// The node that the cell is, which the DOM keeps alive for as long as it keeps `this` alive.
#[inline(always)]
fn node_of(cell: &NodeCell) -> DomNode {
    // SAFETY: The entry points of libweb_rust return live nodes.
    unsafe { DomNode::from_cell(cell) }
}

/// https://dom.spec.whatwg.org/#dom-node-parentnode
#[inline(always)]
pub(crate) fn parent_node(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, TreeLink::Parent))
}

/// https://dom.spec.whatwg.org/#dom-node-firstchild
#[inline(always)]
pub(crate) fn first_child(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, TreeLink::FirstChild))
}

/// https://dom.spec.whatwg.org/#dom-node-lastchild
#[inline(always)]
pub(crate) fn last_child(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, TreeLink::LastChild))
}

/// https://dom.spec.whatwg.org/#dom-node-previoussibling
#[inline(always)]
pub(crate) fn previous_sibling(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, TreeLink::PreviousSibling))
}

/// https://dom.spec.whatwg.org/#dom-node-nextsibling
#[inline(always)]
pub(crate) fn next_sibling(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    Ok(tree_link(this, TreeLink::NextSibling))
}

#[inline(always)]
fn tree_link(this: &DomNode, link: TreeLink) -> Option<DomNode> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::tree_link(this.cell(), link) }.map(node_of)
}

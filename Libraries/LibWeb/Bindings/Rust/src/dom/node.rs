/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of Node that are implemented in Rust, https://dom.spec.whatwg.org/#interface-node

use ak::Utf16String;
use libweb_rust::dom::bindings::{self as dom_bindings, HookException, TreeLink};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::dom_node::{DomNode, hook_exception};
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

/// https://dom.spec.whatwg.org/#dom-node-ownerdocument
#[inline(always)]
pub(crate) fn owner_document(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::owner_document(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-getrootnode
#[inline(always)]
pub(crate) fn get_root_node(this: &DomNode, _: &mut CallContext, options: GetRootNodeOptions) -> WebIdlResult<DomNode> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(node_of(unsafe {
        dom_bindings::get_root_node(this.cell(), options.composed)
    }))
}

/// https://dom.spec.whatwg.org/#dictdef-getrootnodeoptions
pub(crate) struct GetRootNodeOptions {
    pub(crate) composed: bool,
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

/// https://dom.spec.whatwg.org/#dom-node-parentelement
#[inline(always)]
pub(crate) fn parent_element(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::parent_element(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-haschildnodes
#[inline(always)]
pub(crate) fn has_child_nodes(this: &DomNode, _: &mut CallContext) -> WebIdlResult<bool> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::has_child_nodes(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-isequalnode
#[inline(always)]
pub(crate) fn is_equal_node(this: &DomNode, _: &mut CallContext, other_node: Option<DomNode>) -> WebIdlResult<bool> {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::is_equal_node(this.cell(), other_node.as_ref().map(DomNode::cell)) })
}

/// https://dom.spec.whatwg.org/#dom-node-issamenode
#[inline(always)]
pub(crate) fn is_same_node(this: &DomNode, _: &mut CallContext, other_node: Option<DomNode>) -> WebIdlResult<bool> {
    // The isSameNode(otherNode) method steps are to return true if otherNode is this; otherwise false.
    Ok(other_node == Some(*this))
}

/// https://dom.spec.whatwg.org/#dom-node-comparedocumentposition
#[inline(always)]
pub(crate) fn compare_document_position(this: &DomNode, _: &mut CallContext, other: DomNode) -> WebIdlResult<u16> {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::compare_document_position(this.cell(), other.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-contains
#[inline(always)]
pub(crate) fn contains(this: &DomNode, _: &mut CallContext, other: Option<DomNode>) -> WebIdlResult<bool> {
    // SAFETY: The nodes are live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::contains(this.cell(), other.as_ref().map(DomNode::cell)) })
}

/// https://dom.spec.whatwg.org/#dom-parentnode-firstelementchild
#[inline(always)]
pub(crate) fn first_element_child(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::first_element_child(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-lastelementchild
#[inline(always)]
pub(crate) fn last_element_child(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::last_element_child(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-parentnode-childelementcount
#[inline(always)]
pub(crate) fn child_element_count(this: &DomNode, _: &mut CallContext) -> WebIdlResult<u32> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::child_element_count(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-previouselementsibling
#[inline(always)]
pub(crate) fn previous_element_sibling(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::previous_element_sibling(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-nondocumenttypechildnode-nextelementsibling
#[inline(always)]
pub(crate) fn next_element_sibling(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<DomNode>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::next_element_sibling(this.cell()) }.map(node_of))
}

/// https://dom.spec.whatwg.org/#dom-node-nodename
#[inline(always)]
pub(crate) fn node_name(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Utf16String> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::node_name(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
#[inline(always)]
pub(crate) fn text_content(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::text_content(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-textcontent
#[inline(always)]
pub(crate) fn set_text_content(this: &DomNode, cx: &mut CallContext, value: Option<Utf16String>) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { dom_bindings::set_text_content(this.cell(), value.as_ref(), &mut exception) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline(always)]
pub(crate) fn node_value(this: &DomNode, _: &mut CallContext) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::node_value(this.cell()) })
}

/// https://dom.spec.whatwg.org/#dom-node-nodevalue
#[inline(always)]
pub(crate) fn set_node_value(this: &DomNode, cx: &mut CallContext, value: Option<Utf16String>) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The node is live, the slot holds no exception, and the bindings run on the main thread.
    if !unsafe { dom_bindings::set_node_value(this.cell(), value.as_ref(), &mut exception) } {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-normalize
#[inline(always)]
pub(crate) fn normalize(this: &DomNode, _: &mut CallContext) -> WebIdlResult<()> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    unsafe { dom_bindings::normalize(this.cell()) };
    Ok(())
}

/// https://dom.spec.whatwg.org/#dom-node-lookupprefix
#[inline(always)]
pub(crate) fn lookup_prefix(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::lookup_prefix(this.cell(), namespace.as_ref()) })
}

/// https://dom.spec.whatwg.org/#dom-node-lookupnamespaceuri
#[inline(always)]
pub(crate) fn lookup_namespace_uri(
    this: &DomNode,
    _: &mut CallContext,
    prefix: Option<Utf16String>,
) -> WebIdlResult<Option<Utf16String>> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::lookup_namespace_uri(this.cell(), prefix.as_ref()) })
}

/// https://dom.spec.whatwg.org/#dom-node-isdefaultnamespace
#[inline(always)]
pub(crate) fn is_default_namespace(
    this: &DomNode,
    _: &mut CallContext,
    namespace: Option<Utf16String>,
) -> WebIdlResult<bool> {
    // SAFETY: The node is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::is_default_namespace(this.cell(), namespace.as_ref()) })
}

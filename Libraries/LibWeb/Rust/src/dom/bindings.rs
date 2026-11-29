/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry points of the WebIDL bindings of the DOM interfaces that libweb_bindings_rust implements in Rust, which
//! links this crate and calls them as Rust functions, without going through C++. Each mints the main thread token for
//! its call, so the bindings crate never holds one, and takes the nodes the bindings found behind their wrappers as the
//! starts of their cells.

use core::ffi::c_void;
use core::ptr::NonNull;

use super::attr::AttrCore;
use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_core::NodeCore;
use super::node_ref::NodeRef;
use super::prefix::AttrPrefix;
use super::prefix::NodePrefix;
use super::prefix::WrappablePrefix;
use super::prefix::prefix_of;

crate::stage::main_thread_ffi_entries!(without_host);

// The offsets that the engine follows from a node to the node a direct getter returns, and on to that node's wrapper
// in the main world, which it returns without calling the getter. See JS::DirectGetterConfiguration.

/// The offset of Bindings::Wrappable::m_main_world_wrapper, a GC::Weak, in a node.
pub const MAIN_WORLD_WRAPPER_OFFSET: usize = WrappablePrefix::MAIN_WORLD_WRAPPER_OFFSET;
/// The offset of the GC::Member that names the parent of a node.
pub const NODE_PARENT_NODE_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::PARENT_OFFSET;
/// The offset of the GC::Member that names the first child of a node.
pub const NODE_FIRST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::FIRST_CHILD_OFFSET;
/// The offset of the GC::Member that names the last child of a node.
pub const NODE_LAST_CHILD_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::LAST_CHILD_OFFSET;
/// The offset of the GC::Member that names the previous sibling of a node.
pub const NODE_PREVIOUS_SIBLING_OFFSET: usize =
    core::mem::offset_of!(NodePrefix, core) + NodeCore::PREVIOUS_SIBLING_OFFSET;
/// The offset of the GC::Member that names the next sibling of a node.
pub const NODE_NEXT_SIBLING_OFFSET: usize = core::mem::offset_of!(NodePrefix, core) + NodeCore::NEXT_SIBLING_OFFSET;
/// The offset of the GC::Member that names the element of an Attr node.
pub const ATTR_OWNER_ELEMENT_OFFSET: usize = core::mem::offset_of!(AttrPrefix, core) + AttrCore::OWNER_ELEMENT_OFFSET;

/// The class of the C++ object that a wrapper wraps, which is NodeClassId::NotANode for one that is no node.
///
/// # Safety
///
/// `wrappable` must be the start of a live Bindings::Wrappable, such as the cell in the wrappable slot of a platform
/// object.
#[inline(always)]
pub unsafe fn node_class_id_of_wrappable(wrappable: NonNull<c_void>) -> NodeClassId {
    // NB: Every GC::Cell keeps the class id in the embedder's bytes of its header, which are 0, NodeClassId::NotANode,
    //     for a cell that is no node. See Bindings::Wrappable::node_class_id().
    // SAFETY: Guaranteed by the caller.
    unsafe { NodeClassId::of_cell(wrappable.as_ptr().cast_const()) }
}

/// The node's wrapper in the main world, which Bindings::Wrappable::m_main_world_wrapper holds, or none while it has
/// none.
///
/// # Safety
///
/// The node must be live.
#[inline(always)]
pub unsafe fn main_world_wrapper(node: &NodeCell) -> Option<NonNull<c_void>> {
    // SAFETY: Every node starts with a WrappablePrefix, which Node.h asserts, and it is live.
    unsafe { prefix_of::<WrappablePrefix, _>(node).main_world_wrapper() }
}

/// The node, as the steps of a member of an interface it implements hold it.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
unsafe fn node(node: &NodeCell) -> NodeRef {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The node is live.
    unsafe { NodeRef::from_cell(node, &main_thread) }
}

/// https://dom.spec.whatwg.org/#dom-node-nodetype
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn node_type(this: &NodeCell) -> u16 {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The nodeType getter steps are to return the first matching statement, switching on the interface this
    // implements:
    // NB: The core keeps the node's type as the value these steps return.
    this.node_type().value()
}

/// https://dom.spec.whatwg.org/#dom-node-isconnected
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn is_connected(this: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let this = unsafe { node(this) };
    // The isConnected getter steps are to return true, if this is connected; otherwise false.
    this.is_connected()
}

/// The cell of a node that the DOM keeps alive for as long as it keeps `this` alive, which the caller holds.
#[inline(always)]
fn cell_of(_this: &NodeCell, node: NodeRef) -> &NodeCell {
    // SAFETY: The node lives as long as the node the caller holds, for as long as the caller makes no call into C++.
    unsafe { &*core::ptr::from_ref(node.cell()) }
}

/// The behavior of the direct getter of a tree link of the node, which the engine calls only when it does not follow
/// the link itself, see NODE_PARENT_NODE_OFFSET and the others.
///
/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn tree_link(this: &NodeCell, link: TreeLink) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    let linked = match link {
        // https://dom.spec.whatwg.org/#dom-node-parentnode
        // The parentNode getter steps are to return this’s parent.
        TreeLink::Parent => node.parent(),
        // https://dom.spec.whatwg.org/#dom-node-firstchild
        // The firstChild getter steps are to return this’s first child.
        TreeLink::FirstChild => node.first_child(),
        // https://dom.spec.whatwg.org/#dom-node-lastchild
        // The lastChild getter steps are to return this’s last child.
        TreeLink::LastChild => node.last_child(),
        // https://dom.spec.whatwg.org/#dom-node-previoussibling
        // The previousSibling getter steps are to return this’s previous sibling.
        TreeLink::PreviousSibling => node.previous_sibling(),
        // https://dom.spec.whatwg.org/#dom-node-nextsibling
        // The nextSibling getter steps are to return this’s next sibling.
        TreeLink::NextSibling => node.next_sibling(),
    };
    linked.map(|linked| cell_of(this, linked))
}

/// A tree link of a node that an attribute of Node returns.
#[derive(Clone, Copy)]
pub enum TreeLink {
    Parent,
    FirstChild,
    LastChild,
    PreviousSibling,
    NextSibling,
}

/// https://dom.spec.whatwg.org/#dom-attr-ownerelement
///
/// # Safety
///
/// The node must be a live Attr node, and the call must be made on the main thread.
#[inline(always)]
pub unsafe fn attr_owner_element(this: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let node = unsafe { node(this) };
    // The ownerElement getter steps are to return this’s element.
    node.attr_core()
        .expect("the node is an Attr node")
        .owner_element()
        .map(|element| cell_of(this, element))
}

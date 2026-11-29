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

use super::node::NodeCell;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::prefix::WrappablePrefix;
use super::prefix::prefix_of;

crate::stage::main_thread_ffi_entries!(without_host);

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

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of NodeList, https://dom.spec.whatwg.org/#interface-nodelist

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{MarkedVec, Vm, wrappable_of};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

/// The steps of the members of NodeList that the classes implementing it run in C++, as web_dom_node_list_steps()
/// takes them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NodeListSteps {
    Length = 0,
    Item = 1,
}

unsafe extern "C" {
    fn web_dom_node_list_steps(list: NonNull<c_void>, steps: NodeListSteps, index: u32) -> usize;
}

/// The nodes that the list, which the caller holds, represents, in order.
pub(crate) fn nodes_of(vm: &Vm, list: NonNull<c_void>) -> MarkedVec<'_, DomNode> {
    let nodes = MarkedVec::new(vm);
    // SAFETY: The caller keeps the list, and so the nodes it represents, alive.
    let length = unsafe { web_dom_node_list_steps(list, NodeListSteps::Length, 0) };
    for index in 0..u32::try_from(length).expect("a NodeList has at most u32::MAX nodes") {
        // SAFETY: As above.
        let node = unsafe { web_dom_node_list_steps(list, NodeListSteps::Item, index) };
        // SAFETY: As above.
        nodes.push(unsafe { DomNode::from_ptr(node as *mut c_void) }.expect("the list has the index"));
    }
    nodes
}

/// The list that the wrapper `this` wraps.
#[inline(always)]
fn list(this: &CppInterface) -> NonNull<c_void> {
    wrappable_of(&this.wrapper()).expect("a wrapper of a NodeList wraps one")
}

/// https://dom.spec.whatwg.org/#dom-nodelist-length
pub(crate) fn length(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // The length attribute must return the number of nodes represented by the collection.
    // SAFETY: The wrapper keeps the list alive.
    let length = unsafe { web_dom_node_list_steps(list(this), NodeListSteps::Length, 0) };
    Ok(u32::try_from(length).expect("a NodeList has at most u32::MAX nodes"))
}

/// https://dom.spec.whatwg.org/#dom-nodelist-item
pub(crate) fn item(this: &CppInterface, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    // The item(index) method must return the indexth node in the collection. If there is no indexth node in the
    // collection, then the method must return null.
    // SAFETY: The wrapper keeps the list alive.
    let node = unsafe { web_dom_node_list_steps(list(this), NodeListSteps::Item, index) };
    let node = NonNull::new(node as *mut NodeCell);
    // SAFETY: The list keeps the nodes it represents alive, and the caller holds the list.
    Ok(node.map(|node| unsafe { DomNode::from_cell(node.as_ref()) }))
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLCollection, https://dom.spec.whatwg.org/#interface-htmlcollection

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Vm, wrappable_of};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::{BrandedCallContext, on_main_thread};

unsafe extern "C" {
    fn web_dom_html_collection_named_item(collection: NonNull<c_void>, key: usize) -> *const NodeCell;
}

/// The collection that the wrapper `this` wraps.
#[inline(always)]
fn collection(this: &CppInterface) -> NonNull<c_void> {
    wrappable_of(&this.wrapper()).expect("a wrapper of an HTMLCollection wraps one")
}

/// The elements that the collection, which the caller holds, represents, in order.
pub(crate) fn elements_of(vm: &Vm, collection: NonNull<c_void>) -> MarkedVec<'_, DomNode> {
    let cx = on_main_thread(vm);
    let elements = MarkedVec::new(vm);
    // SAFETY: The caller keeps the collection, and so the elements it represents, alive.
    let collection = unsafe { dom_bindings::html_collection(collection) };
    for index in 0..dom_bindings::collection_length(cx, collection) {
        // SAFETY: As above, and the element is pushed to the marked list before anything calls into C++.
        let element = unsafe { dom_bindings::collection_item(cx, collection, index) };
        // SAFETY: As above.
        elements.push(unsafe { DomNode::from_cell(element.expect("the collection has the index")) });
    }
    elements
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
pub(crate) fn length(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // The length getter steps are to return the number of nodes represented by the collection.
    // SAFETY: The wrapper keeps the collection alive, and the bindings run on the main thread.
    Ok(dom_bindings::collection_length(cx, unsafe {
        dom_bindings::html_collection(collection(this))
    }))
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
pub(crate) fn item(this: &CppInterface, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    // The item(index) method steps are to return the indexth element in the collection. If there is no indexth element
    // in the collection, then the method must return null.
    // SAFETY: The wrapper keeps the collection alive, and the bindings run on the main thread. The node is wrapped
    //         before anything calls into C++.
    let element = unsafe { dom_bindings::collection_item(cx, dom_bindings::html_collection(collection(this)), index) };
    // SAFETY: The collection keeps the elements it represents alive, and the caller holds the collection.
    Ok(element.map(|element| unsafe { DomNode::from_cell(element) }))
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
pub(crate) fn named_item(
    this: &CppInterface,
    _: &BrandedCallContext<'_>,
    key: Utf16String,
) -> WebIdlResult<Option<DomNode>> {
    // 1. If key is the empty string, return null.
    if key.is_empty() {
        return Ok(None);
    }

    // 2. Return the first element in the collection for which at least one of the following is true:
    //    - it has an ID which is key;
    //    - it is in the HTML namespace and has a name attribute whose value is key;
    //    or null if there is no such element.
    // NB: C++ keeps the maps from the names of a collection's elements to them, which it finds them in.
    // SAFETY: The wrapper keeps the collection alive, the string is lent for the call, and the bindings run on the main
    //         thread.
    let element = unsafe { web_dom_html_collection_named_item(collection(this), key.raw_identity()).as_ref() };
    // SAFETY: The collection keeps the elements it represents alive, and the caller holds the collection.
    Ok(element.map(|element| unsafe { DomNode::from_cell(element) }))
}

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

/// The steps of the members of HTMLCollection that need the state C++ keeps for a collection, as
/// web_dom_html_collection_steps() takes them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum HTMLCollectionSteps {
    Length = 0,
    Item = 1,
    NamedItem = 2,
}

unsafe extern "C" {
    fn web_dom_html_collection_steps(
        collection: NonNull<c_void>,
        steps: HTMLCollectionSteps,
        index: u32,
        key: usize,
    ) -> usize;
}

/// The collection that the wrapper `this` wraps.
#[inline(always)]
fn collection(this: &CppInterface) -> NonNull<c_void> {
    wrappable_of(&this.wrapper()).expect("a wrapper of an HTMLCollection wraps one")
}

/// The element at `address`, or none for 0, which C++ returns of the collection that the caller holds.
#[inline(always)]
fn element_at(address: usize) -> Option<DomNode> {
    let element = NonNull::new(address as *mut NodeCell)?;
    // SAFETY: The collection keeps the elements it represents alive, and the caller holds the collection.
    Some(unsafe { DomNode::from_cell(element.as_ref()) })
}

/// The elements that the collection, which the caller holds, represents, in order.
pub(crate) fn elements_of(vm: &Vm, collection: NonNull<c_void>) -> MarkedVec<'_, DomNode> {
    let cx = on_main_thread(vm);
    let elements = MarkedVec::new(vm);
    // SAFETY: The caller keeps the collection, and so the elements it represents, alive.
    if let Some(collection) = unsafe { dom_bindings::html_collection_without_cpp_state(collection) } {
        for index in 0..dom_bindings::collection_length(cx, collection) {
            // SAFETY: As above, and the element is pushed to the marked list before anything calls into C++.
            let element = unsafe { dom_bindings::collection_item(cx, collection, index) };
            // SAFETY: As above.
            elements.push(unsafe { DomNode::from_cell(element.expect("the collection has the index")) });
        }
        return elements;
    }
    // SAFETY: As above.
    let length = unsafe { web_dom_html_collection_steps(collection, HTMLCollectionSteps::Length, 0, 0) };
    for index in 0..u32::try_from(length).unwrap_or(u32::MAX) {
        // SAFETY: As above.
        let element = unsafe { web_dom_html_collection_steps(collection, HTMLCollectionSteps::Item, index, 0) };
        elements.push(element_at(element).expect("the collection has the index"));
    }
    elements
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-length
pub(crate) fn length(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    let collection = collection(this);
    // The length getter steps are to return the number of nodes represented by the collection.
    // SAFETY: The wrapper keeps the collection alive, and the bindings run on the main thread.
    if let Some(collection) = unsafe { dom_bindings::html_collection_without_cpp_state(collection) } {
        return Ok(dom_bindings::collection_length(cx, collection));
    }
    // SAFETY: As above.
    let length = unsafe { web_dom_html_collection_steps(collection, HTMLCollectionSteps::Length, 0, 0) };
    Ok(u32::try_from(length).unwrap_or(u32::MAX))
}

/// https://dom.spec.whatwg.org/#dom-htmlcollection-item
pub(crate) fn item(this: &CppInterface, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<DomNode>> {
    let collection = collection(this);
    // The item(index) method steps are to return the indexth element in the collection. If there is no indexth element
    // in the collection, then the method must return null.
    // SAFETY: The wrapper keeps the collection alive, and the bindings run on the main thread.
    if let Some(collection) = unsafe { dom_bindings::html_collection_without_cpp_state(collection) } {
        // SAFETY: The node is wrapped before anything calls into C++.
        let element = unsafe { dom_bindings::collection_item(cx, collection, index) };
        // SAFETY: The collection keeps the elements it represents alive, and the caller holds the collection.
        return Ok(element.map(|element| unsafe { DomNode::from_cell(element) }));
    }
    // SAFETY: As above.
    Ok(element_at(unsafe {
        web_dom_html_collection_steps(collection, HTMLCollectionSteps::Item, index, 0)
    }))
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
    Ok(element_at(unsafe {
        web_dom_html_collection_steps(collection(this), HTMLCollectionSteps::NamedItem, 0, key.raw_identity())
    }))
}

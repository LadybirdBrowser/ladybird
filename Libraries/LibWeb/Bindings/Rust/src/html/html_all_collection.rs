/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLAllCollection that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#the-htmlallcollection-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::wrappable_of;
use libweb_rust::dom::bindings::{self as dom_bindings, AllIndexedOrNamed};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::{wrap_node, wrapped_cpp_object};
use crate::bindings::world::BrandedCallContext;
use crate::dom::node::node_of;

unsafe extern "C" {
    fn web_html_all_collection_named_collection(collection: NonNull<c_void>, name: usize) -> *mut c_void;
}

/// The collection that the wrapper `this` wraps.
#[inline(always)]
fn collection(this: &CppInterface) -> NonNull<c_void> {
    wrappable_of(&this.wrapper()).expect("a wrapper of an HTMLAllCollection wraps one")
}

/// The root of the collection.
#[inline(always)]
fn root<'a>(collection: NonNull<c_void>) -> &'a NodeCell {
    // SAFETY: The wrapper keeps the collection alive, which keeps its root alive.
    unsafe { dom_bindings::html_all_collection_root(collection) }
}

/// The wrapper of the result of getting the "all"-indexed or named element(s) of this given `name_or_index` where
/// `allow_index` is true, or of getting the "all"-named element(s) given it where it is false, which is an element or
/// an HTMLCollection.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#concept-get-all-indexed-or-named
fn get_the_all_indexed_or_named_elements(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    name_or_index: &Utf16String,
    allow_index: bool,
) -> Option<CppInterface> {
    let collection = collection(this);
    // SAFETY: The root is live, and the bindings run on the main thread.
    match unsafe { dom_bindings::html_all_collection_indexed_or_named(root(collection), name_or_index, allow_index) } {
        AllIndexedOrNamed::None => None,
        // SAFETY: The wrapper of an element is a wrapper of an object of (HTMLCollection or Element).
        AllIndexedOrNamed::One(element) => Some(unsafe { CppInterface::from_wrapper(wrap_node(cx, node_of(element))) }),
        AllIndexedOrNamed::Many => {
            // NB: C++ makes the HTMLCollection of the elements whose name or ID is the name.
            // SAFETY: The collection is live, the string is lent for the call, and LibWeb returns a live HTMLCollection.
            let sub_collection = unsafe {
                wrapped_cpp_object(
                    cx,
                    web_html_all_collection_named_collection(collection, name_or_index.raw_identity()),
                )
            };
            Some(sub_collection.expect("LibWeb makes the HTMLCollection"))
        }
    }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-length
pub(crate) fn length(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // The length getter steps are to return the number of nodes represented by the collection.
    // SAFETY: The root is live, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::html_all_collection_length(root(collection(this))) })
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-nameditem
pub(crate) fn named_item(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    name: Utf16String,
) -> WebIdlResult<Option<CppInterface>> {
    // The namedItem(name) method steps are to return the result of getting the "all"-named element(s) from this given
    // name.
    Ok(get_the_all_indexed_or_named_elements(this, cx, &name, false))
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmlallcollection-item
pub(crate) fn item(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    name_or_index: Option<Utf16String>,
) -> WebIdlResult<Option<CppInterface>> {
    // 1. If nameOrIndex was not provided, return null.
    let Some(name_or_index) = name_or_index else {
        return Ok(None);
    };

    // 2. Return the result of getting the "all"-indexed or named element(s) from this, given nameOrIndex.
    Ok(get_the_all_indexed_or_named_elements(this, cx, &name_or_index, true))
}

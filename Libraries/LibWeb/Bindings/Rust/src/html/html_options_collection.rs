/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLOptionsCollection that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#htmloptionscollection

use core::ptr::NonNull;

use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use super::html_select_element::{add_to_options, options_exception};
use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::world::BrandedCallContext;

/// (HTMLElement or long), the before argument of add().
pub(crate) enum HTMLElementOrLong {
    HTMLElement(CppInterface),
    Long(i32),
}

/// The select element on which `this` is rooted.
fn select<'a>(this: &CppInterface) -> &'a NodeCell {
    let collection = NonNull::new(this.cell().as_ptr()).expect("the wrapper wraps a collection");
    // SAFETY: The wrapper keeps the HTMLOptionsCollection alive for the call, and the bindings run on the main thread.
    unsafe { dom_bindings::options_collection_select(collection) }
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
pub(crate) fn length(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
    // The length getter steps are to return the number of nodes represented by the collection.
    Ok(dom_bindings::select_length(cx, select(this)))
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-length
pub(crate) fn set_length(this: &CppInterface, cx: &BrandedCallContext<'_>, value: u32) -> WebIdlResult<()> {
    dom_bindings::set_select_length(cx, select(this), value).map_err(options_exception)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-add
pub(crate) fn add(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    element: CppInterface,
    before: Option<HTMLElementOrLong>,
) -> WebIdlResult<()> {
    add_to_options(select(this), cx, &element, before.as_ref(), false)
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-remove
pub(crate) fn remove(this: &CppInterface, cx: &BrandedCallContext<'_>, index: i32) -> WebIdlResult<()> {
    // The remove(index) method steps are to remove an option from this given index.
    dom_bindings::select_options_remove(cx, select(this), index);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-selectedindex
pub(crate) fn selected_index(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<i32> {
    // The selectedIndex getter steps are to return the selected index of the select element on which this is rooted.
    Ok(dom_bindings::select_selected_index(cx, select(this)))
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-htmloptionscollection-selectedindex
pub(crate) fn set_selected_index(this: &CppInterface, cx: &BrandedCallContext<'_>, value: i32) -> WebIdlResult<()> {
    // The selectedIndex setter steps are to set the selected index of the select element on which this is rooted to
    // the given value.
    dom_bindings::set_select_selected_index(cx, select(this), value);
    Ok(())
}

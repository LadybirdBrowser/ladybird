/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of RadioNodeList, https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#radionodelist

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::wrappable_of;
use libweb_rust::dom::bindings as dom_bindings;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::world::BrandedCallContext;

unsafe extern "C" {
    fn web_dom_live_node_list_update_nodes_for_kind(list: NonNull<c_void>);
}

/// The list that the wrapper `this` wraps, with its nodes brought up to date for libweb_rust to walk it.
#[inline(always)]
fn list(this: &CppInterface) -> NonNull<c_void> {
    let list = wrappable_of(&this.wrapper()).expect("a wrapper of a RadioNodeList wraps one");
    // SAFETY: The wrapper keeps the list alive.
    unsafe { web_dom_live_node_list_update_nodes_for_kind(list) };
    list
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub(crate) fn value(this: &CppInterface, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    // SAFETY: The wrapper keeps the list alive, its nodes are up to date, and the bindings run on the main thread.
    Ok(unsafe { dom_bindings::radio_node_list_value(cx, list(this)) })
}

/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-radionodelist-value
pub(crate) fn set_value(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    // SAFETY: As above.
    unsafe { dom_bindings::set_radio_node_list_value(cx, list(this), &value) };
    Ok(())
}

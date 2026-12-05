/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of WorkerGlobalScope that are implemented in Rust, https://html.spec.whatwg.org/multipage/workers.html#workerglobalscope

use core::ffi::c_void;

use libjs_rust::api::Value;
use libweb_rust::dom::bindings::HookException;

use crate::bindings::conversions::UsvString;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::dom_node::hook_exception;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::bindings::{CallContext, WebIdlResult};
use crate::css::font_face_set::FontFaceSet;
use crate::html::window_or_worker_global_scope::{GlobalScopeObject, global_scope_cell, global_scope_object};
pub(crate) use crate::html::window_or_worker_global_scope::{
    atob, btoa, caches, clear_interval, clear_timeout, cross_origin_isolated, crypto, fetch, indexed_db,
    is_secure_context, origin, performance, queue_microtask, report_error, set_interval, set_timeout,
    structured_clone_member as structured_clone, trusted_types_member as trusted_types,
};

unsafe extern "C" {
    fn web_html_worker_global_scope_import_scripts(
        exception: *mut HookException,
        worker_global_scope: *mut c_void,
        urls: *const usize,
        count: usize,
    ) -> bool;
    fn web_html_worker_global_scope_fonts(worker_global_scope: *mut c_void) -> *mut c_void;
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-self
pub(crate) fn self_(_: &DomEventTarget, cx: &mut CallContext) -> WebIdlResult<Value> {
    // The self attribute must return the WorkerGlobalScope object itself.
    // NB: The object is the global object of its realm.
    Ok(Value::from_object(cx.realm().global_object()))
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-location
pub(crate) fn location(this: &DomEventTarget, cx: &mut CallContext) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::WorkerLocation)
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-worker-navigator
pub(crate) fn navigator(this: &DomEventTarget, cx: &mut CallContext) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::WorkerNavigator)
}

/// https://html.spec.whatwg.org/multipage/workers.html#dom-workerglobalscope-importscripts
pub(crate) fn import_scripts(this: &DomEventTarget, cx: &mut CallContext, urls: Vec<UsvString>) -> WebIdlResult<()> {
    let urls: Vec<usize> = urls.iter().map(|url| url.as_utf16_string().raw_identity()).collect();
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the global scope is live, and the URLs are lent for the call.
    let completed = unsafe {
        web_html_worker_global_scope_import_scripts(
            &raw mut exception,
            global_scope_cell(this),
            urls.as_ptr(),
            urls.len(),
        )
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontfacesource-fonts
pub(crate) fn fonts(this: &DomEventTarget, _: &mut CallContext) -> WebIdlResult<Ref<FontFaceSet>> {
    // SAFETY: The global scope is a live WorkerGlobalScope, which keeps its FontFaceSet.
    let fonts = unsafe { web_html_worker_global_scope_fonts(global_scope_cell(this)) };
    // SAFETY: LibWeb returns the cell of a live FontFaceSet.
    Ok(unsafe { cell_from_abi(fonts) })
}

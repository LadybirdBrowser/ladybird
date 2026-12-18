/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ServiceWorkerGlobalScope that are implemented in Rust,
//! https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope

use core::ffi::c_void;

use libjs_rust::api::Value;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::cookie_store::cookie_store::CookieStore;
use crate::html::window_or_worker_global_scope::{
    GlobalScopeObject, global_scope_cell, global_scope_object, wrapped_global_scope_object,
};
use crate::service_worker::clients::Clients;

unsafe extern "C" {
    /// Runs the skipWaiting() method steps of the ServiceWorkerGlobalScope, and returns their promise, a
    /// WebIDL::Promise.
    fn web_html_service_worker_global_scope_skip_waiting(global_scope: *mut c_void) -> *mut c_void;
}

/// https://cookiestore.spec.whatwg.org/#dom-serviceworkerglobalscope-cookiestore
pub(crate) fn cookie_store(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The cookieStore getter steps are to return this’s associated CookieStore.
    wrapped_global_scope_object(this, cx, |objects| &objects.cookie_store, CookieStore::create)
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-clients
pub(crate) fn clients(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    // The clients getter steps are to return the Clients object that is associated with this.
    wrapped_global_scope_object(this, cx, |objects| &objects.service_worker_clients, Clients::create)
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-registration
pub(crate) fn registration(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::ServiceWorkerRegistration)
}

/// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-serviceworker
pub(crate) fn service_worker(this: &DomEventTarget, cx: &BrandedCallContext<'_>) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::ServiceWorker)
}

/// https://w3c.github.io/ServiceWorker/#dom-serviceworkerglobalscope-skipwaiting
pub(crate) fn skip_waiting<'w>(
    this: &DomEventTarget,
    cx: &mut BrandedCallContext<'w>,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The global scope is live, and LibWeb returns a live promise.
    let promise = unsafe {
        promise_from_abi(web_html_service_worker_global_scope_skip_waiting(global_scope_cell(
            this,
        )))
    };
    Ok(StoredPromise::from(promise).load(cx))
}

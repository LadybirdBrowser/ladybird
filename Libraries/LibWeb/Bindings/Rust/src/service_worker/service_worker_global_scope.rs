/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of ServiceWorkerGlobalScope that are implemented in Rust,
//! https://w3c.github.io/ServiceWorker/#serviceworkerglobalscope

use libjs_rust::api::Value;

use crate::bindings::dom_event_target::DomEventTarget;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::window_or_worker_global_scope::{GlobalScopeObject, global_scope_object};

/// https://cookiestore.spec.whatwg.org/#dom-serviceworkerglobalscope-cookiestore
pub(crate) fn cookie_store(this: &DomEventTarget, cx: &mut CallContext) -> WebIdlResult<Value> {
    global_scope_object(this, cx, GlobalScopeObject::ServiceWorkerCookieStore)
}

/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WorkerLocation, https://html.spec.whatwg.org/multipage/workers.html#worker-locations

use core::ffi::c_void;

use libjs_rust::api::{Trace, Vm};
use liburl_rust::url::ExcludeFragment;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::global_object::CppWorkerGlobalScope;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;

// https://html.spec.whatwg.org/multipage/workers.html#workerlocation
#[derive(Trace)]
pub(crate) struct WorkerLocation {
    // A WorkerLocation object has an associated WorkerGlobalScope object (a WorkerGlobalScope object).
    global_scope: CppWorkerGlobalScope,
}

impl Wrappable for WorkerLocation {}

impl WorkerLocation {
    fn create(vm: &Vm, global_scope: CppWorkerGlobalScope) -> Ref<Self> {
        allocate(vm, |_| Self { global_scope })
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-href
    pub(crate) fn href(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The href getter steps are to return this's WorkerGlobalScope object's url, serialized.
        Ok(UsvString::from_utf8(
            self.global_scope.url().serialize(ExcludeFragment::No),
        ))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-origin
    pub(crate) fn origin(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The origin getter steps are to return the serialization of this's WorkerGlobalScope object's url's origin.
        Ok(UsvString::from_utf8(&self.global_scope.url().origin().serialize()))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-protocol
    pub(crate) fn protocol(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The protocol getter steps are to return this's WorkerGlobalScope object's url's scheme, followed by ":".
        Ok(UsvString::from_utf8(&format!("{}:", self.global_scope.url().scheme())))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-host
    pub(crate) fn host(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The host getter steps are:
        // 1. Let url be this's WorkerGlobalScope object's url.
        let url = self.global_scope.url();

        // 2. If url's host is null, return the empty string.
        let Some(host) = url.serialized_host() else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. If url's port is null, return url's host, serialized.
        let Some(port) = url.port() else {
            return Ok(UsvString::from_utf8(host));
        };

        // 4. Return url's host, serialized, followed by ":" and url's port, serialized.
        Ok(UsvString::from_utf8(&format!("{host}:{port}")))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-hostname
    pub(crate) fn hostname(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The hostname getter steps are:
        // 1. Let host be this's WorkerGlobalScope object's url's host.
        let url = self.global_scope.url();

        // 2. If host is null, return the empty string.
        // 3. Return host, serialized.
        Ok(UsvString::from_utf8(url.serialized_host().unwrap_or_default()))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-port
    pub(crate) fn port(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The port getter steps are:
        // 1. Let port be this's WorkerGlobalScope object's url's port.
        // 2. If port is null, return the empty string.
        let Some(port) = self.global_scope.url().port() else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return port, serialized.
        Ok(UsvString::from_utf8(&port.to_string()))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-pathname
    pub(crate) fn pathname(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The pathname getter steps are to return the result of URL path serializing this's WorkerGlobalScope object's url.
        Ok(UsvString::from_utf8(self.global_scope.url().serialize_path()))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-search
    pub(crate) fn search(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The search getter steps are:
        // 1. Let query be this's WorkerGlobalScope object's url's query.
        let url = self.global_scope.url();

        // 2. If query is either null or the empty string, return the empty string.
        let Some(query) = url.query().filter(|query| !query.is_empty()) else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return "?", followed by query.
        Ok(UsvString::from_utf8(&format!("?{query}")))
    }

    // https://html.spec.whatwg.org/multipage/workers.html#dom-workerlocation-hash
    pub(crate) fn hash(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        // The hash getter steps are:
        // 1. Let fragment be this's WorkerGlobalScope object's url's fragment.
        let url = self.global_scope.url();

        // 2. If fragment is either null or the empty string, return the empty string.
        let Some(fragment) = url.fragment().filter(|fragment| !fragment.is_empty()) else {
            return Ok(UsvString::from_utf8(""));
        };

        // 3. Return "#", followed by fragment.
        Ok(UsvString::from_utf8(&format!("#{fragment}")))
    }
}

/// A new WorkerLocation, whose WorkerGlobalScope object is the given one.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_worker_location_create(global_scope: *mut c_void) -> *mut c_void {
    // SAFETY: LibWeb passes a live WorkerGlobalScope.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(global_scope) };
    // SAFETY: LibWeb passes a live WorkerGlobalScope.
    let global_scope = unsafe { CppWorkerGlobalScope::from_raw(global_scope) };
    cell_into_abi(WorkerLocation::create(vm, global_scope))
}

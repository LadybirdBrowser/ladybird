/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CacheStorage, https://w3c.github.io/ServiceWorker/#cachestorage-interface

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use super::cache::{CacheQueryOptions, construct_request};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::promise::{WebIdlPromise, reject_promise_with_exception};
use crate::bindings::world::StoredPromise;
use crate::bindings::{CallContext, WebIdlResult};
use crate::fetch::request::RequestInfo;
use crate::service_worker::service_worker_container::{ServiceWorkerRequestKind, add_pending_request};

unsafe extern "C" {
    fn web_service_worker_cache_storage_name_operation(
        settings_object: *mut c_void,
        request_id: u64,
        operation: u8,
        cache_name: *const u16,
        cache_name_length: usize,
    );
    fn web_service_worker_cache_storage_match(
        settings_object: *mut c_void,
        request_id: u64,
        request: *mut c_void,
        ignore_search: bool,
        ignore_method: bool,
        ignore_vary: bool,
        has_cache_name: bool,
        cache_name: *const u16,
        cache_name_length: usize,
    );
}

// https://w3c.github.io/ServiceWorker/#dictdef-multicachequeryoptions
#[derive(Clone, Trace)]
pub(crate) struct MultiCacheQueryOptions {
    pub(crate) parent: CacheQueryOptions,
    pub(crate) cache_name: Option<Utf16String>,
}

/// In the order of Web::ServiceWorker::CacheStorageNameOperation, which C++ takes as its underlying value.
#[derive(Clone, Copy)]
#[repr(u8)]
enum NameOperation {
    Has,
    Open,
    Delete,
    Keys,
}

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
// https://w3c.github.io/ServiceWorker/#relevant-name-to-cache-map
// The relevant name to cache map for a CacheStorage object is the name to cache map associated with the result of
// running obtain a local storage bottle map with the object's relevant settings object and "caches".
// NB: The Hub holds the name to cache maps and runs the steps of the methods that work on them.
#[derive(Trace)]
pub(crate) struct CacheStorage {}

impl Wrappable for CacheStorage {}

impl CacheStorage {
    // https://w3c.github.io/ServiceWorker/#cache-storage-match
    pub(crate) fn r#match(
        _: &Ref<Self>,
        cx: &mut CallContext,
        promise: StoredPromise,
        request: RequestInfo,
        options: MultiCacheQueryOptions,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        let vm = cx.vm();
        let realm = cx.realm();

        // AD-HOC: The request is converted before it is known that a cache will be looked in, matching other engines.
        //         A request that cannot be converted rejects the promise where the steps look in no cache.
        // https://w3c.github.io/ServiceWorker/#cache-matchall
        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            // 1. If request is a Request object, then:
            //    1. Set r to request's request.
            //    2. If r's method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
            //       empty array.
            // NB: The Hub finds no response for such a request.
            RequestInfo::Request(request) => request.request().clone(),
            // 2. Else if request is a string, then:
            //    1. Set r to the associated request of the result of invoking the initial value of Request as
            //       constructor with request as its argument. If this throws an exception, return a promise rejected
            //       with that exception.
            request @ RequestInfo::USVString(_) => match construct_request(vm, realm, &request) {
                Ok(inner_request) => inner_request,
                Err(exception) => {
                    reject_promise_with_exception(vm, promise, exception);
                    return Ok(());
                }
            },
        };

        // 1. If options["cacheName"] exists, then:
        //    1. Return a new promise promise and run the following substeps in parallel:
        //       1. For each cacheName → cache of the relevant name to cache map:
        //          1. If options["cacheName"] matches cacheName, then:
        //             1. Resolve promise with the result of running the algorithm specified in match(request,
        //                options) method of Cache interface with request and options (providing cache as
        //                thisArgument to the [[Call]] internal method of match(request, options).)
        //             2. Abort these steps.
        //       2. Resolve promise with undefined.
        // 2. Else:
        //    1. Let promise be a promise resolved with undefined.
        //    2. For each cacheName → cache of the relevant name to cache map:
        //       1. Set promise to the result of reacting to itself with a fulfillment handler that, when called with
        //          argument response, performs the following substeps:
        //          1. If response is not undefined, return response.
        //          2. Return the result of running the algorithm specified in match(request, options) method of
        //             Cache interface with request and options as the arguments (providing cache as thisArgument to
        //             the [[Call]] internal method of match(request, options).)
        //    3. Return promise.
        let request_id = add_pending_request(vm, promise, ServiceWorkerRequestKind::CacheStorageMatch);
        let cache_name = options.cache_name.as_ref().map(Utf16String::to_utf16);
        let (cache_name_pointer, cache_name_length) =
            cache_name.as_ref().map_or((core::ptr::null(), 0), |cache_name| {
                (cache_name.as_ptr(), cache_name.len())
            });
        // SAFETY: The realm and the request are live, and the cache name is lent for the call.
        unsafe {
            web_service_worker_cache_storage_match(
                settings_object_of_realm(Vm::of_this_thread(), realm).as_ptr(),
                request_id,
                inner_request.as_ptr(),
                options.parent.ignore_search,
                options.parent.ignore_method,
                options.parent.ignore_vary,
                cache_name.is_some(),
                cache_name_pointer,
                cache_name_length,
            );
        }
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-has
    pub(crate) fn has(
        _: &Ref<Self>,
        cx: &mut CallContext,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. For each key → value of the relevant name to cache map:
        //       1. If cacheName matches key, resolve promise with true and abort these steps.
        //    2. Resolve promise with false.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            cx.realm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageHas,
            NameOperation::Has,
            Some(&cache_name),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-open
    pub(crate) fn open(
        _: &Ref<Self>,
        cx: &mut CallContext,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. For each key → value of the relevant name to cache map:
        //       1. If cacheName matches key, then:
        //          1. Resolve promise with a new Cache object that represents value.
        //          2. Abort these steps.
        //    2. Let cache be a new request response list.
        //    3. Set the relevant name to cache map[cacheName] to cache. If this cache write operation failed due to
        //       exceeding the granted quota limit, reject promise with a QuotaExceededError and abort
        //       these steps.
        //    4. Resolve promise with a new Cache object that represents cache.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            cx.realm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageOpen,
            NameOperation::Open,
            Some(&cache_name),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-delete
    pub(crate) fn delete(
        _: &Ref<Self>,
        cx: &mut CallContext,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        let promise = promise.raw();
        // 1. Let promise be the result of running the algorithm specified in has(cacheName) method with cacheName.
        // 2. Return the result of reacting to promise with a fulfillment handler that, when called with argument
        //    cacheExists, performs the following substeps:
        //    1. If cacheExists is false, then:
        //       1. Return false.
        //    2. Let cacheJobPromise be a new promise.
        //    3. Run the following substeps in parallel:
        //       1. Remove the relevant name to cache map[cacheName].
        //       2. Resolve cacheJobPromise with true.
        //    4. Return cacheJobPromise.
        perform_name_operation(
            cx.vm(),
            cx.realm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageDelete,
            NameOperation::Delete,
            Some(&cache_name),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-keys
    pub(crate) fn keys(_: &Ref<Self>, cx: &mut CallContext, promise: StoredPromise) -> WebIdlResult<()> {
        let promise = promise.raw();
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. Let cacheKeys be the result of getting the keys of the relevant name to cache map.
        //    2. Resolve promise with cacheKeys.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            cx.realm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageKeys,
            NameOperation::Keys,
            None,
        );
        Ok(())
    }
}

fn perform_name_operation(
    vm: &Vm,
    realm: Gc<Realm>,
    promise: WebIdlPromise,
    kind: ServiceWorkerRequestKind,
    operation: NameOperation,
    cache_name: Option<&Utf16String>,
) {
    let request_id = add_pending_request(vm, promise, kind);
    let cache_name = cache_name.map(Utf16String::to_utf16);
    let (cache_name_pointer, cache_name_length) = cache_name.as_ref().map_or((core::ptr::null(), 0), |cache_name| {
        (cache_name.as_ptr(), cache_name.len())
    });
    // SAFETY: The realm is live, and the cache name is lent for the call.
    unsafe {
        web_service_worker_cache_storage_name_operation(
            settings_object_of_realm(Vm::of_this_thread(), realm).as_ptr(),
            request_id,
            operation as u8,
            cache_name_pointer,
            cache_name_length,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_cache_storage_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| CacheStorage {}))
}

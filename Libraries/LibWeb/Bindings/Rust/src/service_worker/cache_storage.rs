/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CacheStorage, https://w3c.github.io/ServiceWorker/#cachestorage-interface

use core::ffi::c_void;
use std::collections::HashMap;

use ak::Utf16String;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Object, PrimitiveString, Trace, Value,
    Vm,
};

use super::cache::{Cache, CacheQueryOptions, RequestResponseListRef, create_request_response_list};
use crate::bindings::interface::{
    Ref, Wrappable, allocate, cell_into_abi, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{
    WebIdlPromise, create_promise, create_resolved_promise, deferred_invoke, react_to_promise, reject_promise,
    resolve_promise, upon_fulfillment,
};
use crate::bindings::{CallContext, WebIdlResult};
use crate::fetch::request::RequestInfo;

// https://w3c.github.io/ServiceWorker/#dictdef-multicachequeryoptions
#[derive(Clone, Trace)]
pub(crate) struct MultiCacheQueryOptions {
    pub(crate) parent: CacheQueryOptions,
    pub(crate) cache_name: Option<Utf16String>,
}

// https://w3c.github.io/ServiceWorker/#dfn-name-to-cache-map
// NB: The order of an entry is when it was added, which keys() lists the entries in.
#[derive(Default, Trace)]
struct NameToCacheMap {
    entries: HashMap<Utf16String, (u64, RequestResponseListRef)>,
    next_order: u64,
}

impl NameToCacheMap {
    fn get(&self, cache_name: &Utf16String) -> Option<RequestResponseListRef> {
        self.entries.get(cache_name).map(|(_, cache)| *cache)
    }

    /// The names of the caches of the map, in the order they were added.
    fn keys(&self) -> Vec<Utf16String> {
        let mut keys: Vec<_> = self
            .entries
            .iter()
            .map(|(cache_name, (order, _))| (*order, cache_name))
            .collect();
        keys.sort_unstable_by_key(|(order, _)| *order);
        keys.into_iter().map(|(_, cache_name)| cache_name.clone()).collect()
    }
}

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
#[derive(Trace)]
pub(crate) struct CacheStorage {
    name_to_cache_map: GcRefCell<NameToCacheMap>,
}

impl Wrappable for CacheStorage {}

impl CacheStorage {
    // https://w3c.github.io/ServiceWorker/#relevant-name-to-cache-map
    fn relevant_name_to_cache_map(&self) -> &GcRefCell<NameToCacheMap> {
        // The relevant name to cache map for a CacheStorage object is the name to cache map associated with the
        // result of running obtain a local storage bottle map with the object’s relevant settings object and "caches".

        // FIXME: We don't yet have a way to serialize request/response pairs for storage in the UI process. For now,
        //        we use an ephemeral name to cache map.
        &self.name_to_cache_map
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-match
    pub(crate) fn r#match(
        this: &Ref<Self>,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        request: RequestInfo,
        options: MultiCacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. If options["cacheName"] exists, then:
        if options.cache_name.is_some() {
            // 1. Return a new promise promise and run the following substeps in parallel:
            deferred_invoke(
                vm,
                (*this, realm, promise, request, options),
                |vm, (this, realm, promise, request, options)| {
                    with_temporary_execution_context_and_callbacks(realm, || {
                        // 1. For each cacheName → cache of the relevant name to cache map:
                        //     1. If options["cacheName"] matches cacheName, then:
                        let cache = options
                            .cache_name
                            .as_ref()
                            .and_then(|cache_name| this.relevant_name_to_cache_map().borrow().get(cache_name));
                        if let Some(cache) = cache {
                            // 1. Resolve promise with the result of running the algorithm specified in match(request,
                            //    options) method of Cache interface with request and options (providing cache as
                            //    thisArgument to the [[Call]] internal method of match(request, options).)
                            let match_promise = create_promise(vm, realm);
                            Cache::match_steps(vm, realm, cache, match_promise, request, options.parent);
                            resolve_promise(vm, promise, Value::from_object(match_promise.promise()));

                            // 2. Abort these steps.
                            return;
                        }

                        // 2. Resolve promise with undefined.
                        resolve_promise(vm, promise, Value::UNDEFINED);
                    });
                },
            );
        }
        // 2. Else:
        else {
            // 1. Let promise be a promise resolved with undefined.
            let mut internal_promise = create_resolved_promise(vm, realm, Value::UNDEFINED);

            // 2. For each cacheName → cache of the relevant name to cache map:
            let cache_names = this.relevant_name_to_cache_map().borrow().keys();
            for cache_name in &cache_names {
                let Some(cache_list) = this.relevant_name_to_cache_map().borrow().get(cache_name) else {
                    continue;
                };

                // 1. Set promise to the result of reacting to itself with a fulfillment handler that, when called with
                //    argument response, performs the following substeps:
                let lookup = allocate_match_lookup(vm, cache_list, request.clone(), options.parent);
                internal_promise = upon_fulfillment(vm, internal_promise, lookup, |cx, lookup, response| {
                    let vm = cx.vm();
                    let realm = cx.realm();
                    with_temporary_execution_context_and_callbacks(realm, || {
                        // 1. If response is not undefined, return response.
                        if !response.is_undefined() {
                            return Ok(response);
                        }

                        // 2. Return the result of running the algorithm specified in match(request, options) method of
                        //    Cache interface with request and options as the arguments (providing cache as
                        //    thisArgument to the [[Call]] internal method of match(request, options).)
                        let match_promise = create_promise(vm, realm);
                        Cache::match_steps(
                            vm,
                            realm,
                            lookup.cache,
                            match_promise,
                            lookup.request.clone(),
                            lookup.options,
                        );
                        Ok(Value::from_object(match_promise.promise()))
                    })
                });
            }

            react_to_promise(
                vm,
                internal_promise,
                promise,
                Some(|cx, promise, value| {
                    resolve_promise(cx.vm(), promise, value);
                    Ok(Value::UNDEFINED)
                }),
                Some(|cx, promise, reason| {
                    reject_promise(cx.vm(), promise, reason);
                    Ok(Value::UNDEFINED)
                }),
            );
        }
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-has
    pub(crate) fn has(
        this: &Ref<Self>,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 2. Run the following substeps in parallel:
        deferred_invoke(
            cx.vm(),
            (*this, cx.realm(), promise, cache_name),
            |vm, (this, realm, promise, cache_name)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. For each key -> value of the relevant name to cache map:
                    //     1. If cacheName matches key, resolve promise with true and abort these steps.
                    // 2. Resolve promise with false.
                    let contains_cache = this
                        .relevant_name_to_cache_map()
                        .borrow()
                        .entries
                        .contains_key(&cache_name);
                    resolve_promise(vm, promise, Value::from_bool(contains_cache));
                });
            },
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-open
    pub(crate) fn open(
        this: &Ref<Self>,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 2. Run the following substeps in parallel:
        deferred_invoke(
            cx.vm(),
            (*this, cx.realm(), promise, cache_name),
            |vm, (this, realm, promise, cache_name)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. If cacheName matches an existing cache, resolve promise with a new Cache object that
                    //    represents it.
                    // 2. Otherwise, create a new request response list and set the relevant name to cache
                    //    map[cacheName] to it. If this cache write operation failed due to exceeding the granted quota
                    //    limit, reject promise with a QuotaExceededError and abort these steps.
                    // FIXME: Handle cache quotas.
                    let cache = this.get_or_create_cache(vm, cache_name);

                    // 4. Resolve promise with a new Cache object that represents cache.
                    let cache_object = allocate(vm, |_| Cache::new(cache));
                    let cx = CallContext::new(vm, realm);
                    resolve_promise(vm, promise, Value::from_object(wrap(&cx, cache_object)));
                });
            },
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-delete
    pub(crate) fn delete(
        this: &Ref<Self>,
        cx: &mut CallContext,
        promise: WebIdlPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 2. Run the following substeps in parallel:
        deferred_invoke(
            cx.vm(),
            (*this, cx.realm(), promise, cache_name),
            |vm, (this, realm, promise, cache_name)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. If cacheName does not match an entry, resolve promise with false and abort these steps.
                    // 2. Otherwise, remove the relevant name to cache map[cacheName] and resolve promise with true.
                    let removed_cache = this
                        .relevant_name_to_cache_map()
                        .borrow_mut(vm)
                        .entries
                        .remove(&cache_name)
                        .is_some();
                    resolve_promise(vm, promise, Value::from_bool(removed_cache));

                    // Note: After this step, the existing DOM objects (i.e. the currently referenced Cache, Request,
                    //       and Response objects) should remain functional.
                });
            },
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-keys
    pub(crate) fn keys(this: &Ref<Self>, cx: &mut CallContext, promise: WebIdlPromise) -> WebIdlResult<()> {
        // 2. Run the following substeps in parallel:
        deferred_invoke(cx.vm(), (*this, cx.realm(), promise), |vm, (this, realm, promise)| {
            with_temporary_execution_context_and_callbacks(realm, || {
                // 1. Let cacheKeys be the result of getting the keys of the relevant name to cache map.
                let cache_keys = this.relevant_name_to_cache_map().borrow().keys();

                // Note: The items in the result ordered set are in the order that their corresponding entry was added
                //       to the name to cache map.

                // 2. Resolve promise with cacheKeys.
                let values = MarkedVec::with_capacity(vm, cache_keys.len());
                for cache_key in cache_keys {
                    values.push(Value::from_string(PrimitiveString::create(vm, cache_key)));
                }
                let array = Array::create_from_list(vm, realm, &values);
                resolve_promise(vm, promise, Value::from_object(array.upcast::<Object>()));
            });
        });
        Ok(())
    }

    fn get_or_create_cache(&self, vm: &Vm, cache_name: Utf16String) -> RequestResponseListRef {
        if let Some(cache) = self.relevant_name_to_cache_map().borrow().get(&cache_name) {
            return cache;
        }

        let cache = create_request_response_list(vm);
        let mut map = self.relevant_name_to_cache_map().borrow_mut(vm);
        let order = map.next_order;
        map.next_order += 1;
        map.entries.insert(cache_name, (order, cache));
        cache
    }
}

/// What a fulfillment handler of the match() steps over every cache captures.
#[derive(Trace)]
struct MatchLookup {
    cache: RequestResponseListRef,
    request: RequestInfo,
    options: CacheQueryOptions,
}

static MATCH_LOOKUP_CLASS: EmbedderClass<MatchLookup> = EmbedderClass::new("CacheStorageMatchLookup");

impl EmbedderValue for MatchLookup {
    const CLASS: &'static EmbedderClass<Self> = &MATCH_LOOKUP_CLASS;
}

fn allocate_match_lookup(
    vm: &Vm,
    cache: RequestResponseListRef,
    request: RequestInfo,
    options: CacheQueryOptions,
) -> Gc<EmbedderCell<MatchLookup>> {
    MATCH_LOOKUP_CLASS.allocate(vm, |_| MatchLookup {
        cache,
        request,
        options,
    })
}

/// A new CacheStorage, with an empty name to cache map.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_cache_storage_create() -> *mut c_void {
    let vm = Vm::of_this_thread();
    cell_into_abi(allocate(vm, |_| CacheStorage {
        name_to_cache_map: GcRefCell::new(NameToCacheMap::default()),
    }))
}

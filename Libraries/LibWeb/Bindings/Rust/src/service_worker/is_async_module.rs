/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Is Async Module, https://w3c.github.io/ServiceWorker/#is-async-module

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Module};

use crate::html::import_meta::web_html_resolve_module_specifier;
use crate::html::module_loading::module_type_from_module_request;
use crate::html::scripts::javascript_state_of;

unsafe extern "C" {
    /// The module script that the module map of the settings object of the HTML::Script holds for the URL, serialized,
    /// and the module type, each an AK::Utf16String that the caller lends, or null if the map holds none.
    fn web_service_worker_module_map_module_script(script: *mut c_void, url: usize, module_type: usize) -> *mut c_void;
}

/// The record of the HTML::Script, a module script, if it has one.
fn record_of(module_script: NonNull<c_void>) -> Option<Gc<Module>> {
    javascript_state_of(module_script).module_record()
}

/// Is Async Module, given record, the module script whose record it is, and seen. moduleMap is the module map of the
/// settings object of the module script.
/// https://w3c.github.io/ServiceWorker/#is-async-module
fn is_async_module(record: Gc<Module>, module_script: NonNull<c_void>, seen: &mut Vec<Utf16String>) -> bool {
    // 1. If record is not a Cyclic Module Record, then:
    let Some(record) = record.as_cyclic_module() else {
        // 1. Return false.
        return false;
    };

    // 2. If record.[[Async]] is true, then:
    if record.has_top_level_await() {
        // 1. Return true.
        return true;
    }

    // 3. For each string requested of record.[[RequestedModules]]:
    for requested in record.requested_modules() {
        // 1. Let url be the result of resolving a module specifier given base and requested.
        // 2. Assert: url is never failure, because resolving a module specifier must have been previously successful
        //    with these same two arguments.
        // AD-HOC: The specifier is resolved against the module script that requests it instead of base, as it was when
        //         the module was fetched.
        let mut url = 0;
        // SAFETY: The script is live, the specifier is lent for the call, and the out parameter outlives it.
        let resolved = unsafe {
            web_html_resolve_module_specifier(
                module_script.as_ptr(),
                requested.module_specifier.raw_identity(),
                &raw mut url,
            )
        };
        // SAFETY: LibWeb writes a string that it gives up.
        let url = unsafe { Utf16String::from_raw_owned(url) };
        assert!(
            resolved,
            "resolving the module specifier succeeded when the module was fetched"
        );

        // 3. If seen does not contain url, then:
        if seen.contains(&url) {
            continue;
        }

        // 1. Append url to seen.
        seen.push(url.clone());

        // 2. If moduleMap[url] does not have a record, then:
        let module_type = module_type_from_module_request(requested);
        // SAFETY: The script is live, and the strings are lent for the call.
        let requested_module_script = NonNull::new(unsafe {
            web_service_worker_module_map_module_script(
                module_script.as_ptr(),
                url.raw_identity(),
                module_type.raw_identity(),
            )
        });
        let Some((requested_module_script, requested_record)) =
            requested_module_script.and_then(|script| Some((script, record_of(script)?)))
        else {
            // 1. Return false.
            return false;
        };

        // 3. If Is Async Module for moduleMap[url]'s record, moduleMap, base, and seen is true, then:
        if is_async_module(requested_record, requested_module_script, seen) {
            // 1. Return true.
            return true;
        }
    }

    // 4. Return false.
    false
}

/// Whether Is Async Module is true for the record of the HTML::ModuleScript that C++ lends, with an empty seen.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_is_async_module(module_script: NonNull<c_void>) -> bool {
    let mut seen = Vec::new();
    record_of(module_script).is_some_and(|record| is_async_module(record, module_script, &mut seen))
}

/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorker, https://w3c.github.io/ServiceWorker/#serviceworker-interface
//!
//! A ServiceWorker object represents a service worker, which C++ keeps as a ServiceWorkerRecord.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace};

use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    /// The serialization of the script URL of the service worker, which LibWeb hands over.
    fn web_service_worker_record_script_url(record: *mut c_void) -> usize;
}

// https://w3c.github.io/ServiceWorker/#enumdef-serviceworkerstate
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "C++ passes the variants"))]
pub(crate) enum ServiceWorkerState {
    Parsed,
    Installing,
    Installed,
    Activating,
    Activated,
    Redundant,
}

// https://w3c.github.io/ServiceWorker/#serviceworker-interface
#[derive(Trace)]
pub(crate) struct ServiceWorker {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// The service worker that the object represents.
    #[gc(untraced = "a ServiceWorkerRecord is no cell")]
    service_worker: NonNull<c_void>,
    #[gc(untraced = "an enum holds no cells")]
    state: ServiceWorkerState,
}

impl Wrappable for ServiceWorker {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for ServiceWorker {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl ServiceWorker {
    // https://w3c.github.io/ServiceWorker/#dom-serviceworker-scripturl
    pub(crate) fn script_url(&self, _: &mut CallContext) -> WebIdlResult<UsvString> {
        // The scriptURL getter steps are to return the service worker's serialized script url.
        // SAFETY: The service worker is live, and LibWeb hands over the string.
        let script_url =
            unsafe { Utf16String::from_raw_owned(web_service_worker_record_script_url(self.service_worker.as_ptr())) };
        Ok(UsvString::from_ascii_string(script_url))
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworker-state
    pub(crate) fn state(&self, _: &mut CallContext) -> WebIdlResult<ServiceWorkerState> {
        // The state attribute must return the value (in ServiceWorkerState enumeration) to which it was last set.
        Ok(self.state)
    }
}

/// A new ServiceWorker in the realm that represents the service worker, whose state it takes.
///
/// # Safety
///
/// `service_worker` must be a live ServiceWorkerRecord that outlives the object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_create(
    realm: Gc<Realm>,
    service_worker: NonNull<c_void>,
    state: ServiceWorkerState,
) -> *mut c_void {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()) };
    let object = allocate(vm, |_| ServiceWorker {
        event_target: CppEventTarget::new(),
        realm,
        service_worker,
        state,
    });
    object.event_target.set_owner(object);
    cell_into_abi(object)
}

/// The ServiceWorker that a cell of the interface is.
pub(crate) fn service_worker_from_abi(cell: *mut c_void) -> Option<Ref<ServiceWorker>> {
    // SAFETY: LibWeb passes null or the live cell of a ServiceWorker.
    (!cell.is_null()).then(|| unsafe { crate::bindings::interface::cell_from_abi::<ServiceWorker>(cell) })
}

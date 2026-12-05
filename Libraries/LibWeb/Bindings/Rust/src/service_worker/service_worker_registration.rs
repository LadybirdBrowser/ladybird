/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! ServiceWorkerRegistration, https://w3c.github.io/ServiceWorker/#serviceworkerregistration-interface
//!
//! A ServiceWorkerRegistration object represents a service worker registration, which C++ keeps as a reference
//! counted ServiceWorker::Registration. The object holds a reference to it.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace};

use super::service_worker::{ServiceWorker, service_worker_from_abi};
use crate::bindings::conversions::UsvString;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    fn web_service_worker_registration_unref(registration: *mut c_void);
    /// The serialization of the scope url of the registration, which LibWeb hands over.
    fn web_service_worker_registration_scope_url(registration: *mut c_void) -> usize;
    fn web_service_worker_registration_update_via_cache(registration: *mut c_void) -> ServiceWorkerUpdateViaCache;
}

// https://w3c.github.io/ServiceWorker/#enumdef-serviceworkerupdateviacache
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(web_idl_bindings, expect(dead_code, reason = "C++ passes the variants"))]
pub(crate) enum ServiceWorkerUpdateViaCache {
    Imports,
    All,
    None,
}

/// https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration
struct CppRegistration(NonNull<c_void>);

impl Drop for CppRegistration {
    fn drop(&mut self) {
        // SAFETY: This holds a reference to the registration, which it lets go of.
        unsafe { web_service_worker_registration_unref(self.0.as_ptr()) };
    }
}

// https://w3c.github.io/ServiceWorker/#serviceworkerregistration-interface
#[derive(Trace)]
pub(crate) struct ServiceWorkerRegistration {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    // https://w3c.github.io/ServiceWorker/#serviceworkerregistration-service-worker-registration
    #[gc(untraced = "a registration is no cell")]
    registration: CppRegistration,
    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-installing
    installing: Option<Ref<ServiceWorker>>,
    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-waiting
    waiting: Option<Ref<ServiceWorker>>,
    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-active
    active: Option<Ref<ServiceWorker>>,
}

impl Wrappable for ServiceWorkerRegistration {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for ServiceWorkerRegistration {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl ServiceWorkerRegistration {
    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-installing
    pub(crate) fn installing(&self, _: &mut CallContext) -> WebIdlResult<Option<Ref<ServiceWorker>>> {
        Ok(self.installing)
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-waiting
    pub(crate) fn waiting(&self, _: &mut CallContext) -> WebIdlResult<Option<Ref<ServiceWorker>>> {
        Ok(self.waiting)
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-active
    pub(crate) fn active(&self, _: &mut CallContext) -> WebIdlResult<Option<Ref<ServiceWorker>>> {
        Ok(self.active)
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-scope
    pub(crate) fn scope(&self, _: &mut CallContext) -> WebIdlResult<UsvString> {
        // The scope getter steps are to return the serialized this's service worker registration's scope url.
        // SAFETY: The registration is live, and LibWeb hands over the string.
        let scope_url = unsafe {
            Utf16String::from_raw_owned(web_service_worker_registration_scope_url(self.registration.0.as_ptr()))
        };
        Ok(UsvString::from_ascii_string(scope_url))
    }

    // https://w3c.github.io/ServiceWorker/#dom-serviceworkerregistration-updateviacache
    pub(crate) fn update_via_cache(&self, _: &mut CallContext) -> WebIdlResult<ServiceWorkerUpdateViaCache> {
        // The updateViaCache getter steps are to return this's service worker registration's update via cache mode.
        // SAFETY: The registration is live.
        Ok(unsafe { web_service_worker_registration_update_via_cache(self.registration.0.as_ptr()) })
    }
}

/// A new ServiceWorkerRegistration in the realm that represents the registration, whose reference it takes over, with
/// the ServiceWorker objects of its installing, waiting and active workers, each null where it has none.
///
/// # Safety
///
/// `registration` must be a registration that LibWeb hands a reference to, and the workers null or live cells of
/// ServiceWorker objects.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_registration_create(
    realm: Gc<Realm>,
    registration: NonNull<c_void>,
    installing: *mut c_void,
    waiting: *mut c_void,
    active: *mut c_void,
) -> *mut c_void {
    // SAFETY: The caller passes a live realm.
    let vm = unsafe { crate::bindings::cpp_cell::vm_of_cell(realm.as_ptr().cast()) };
    let object = allocate(vm, |_| ServiceWorkerRegistration {
        event_target: CppEventTarget::new(),
        realm,
        registration: CppRegistration(registration),
        installing: service_worker_from_abi(installing),
        waiting: service_worker_from_abi(waiting),
        active: service_worker_from_abi(active),
    });
    object.event_target.set_owner(object);
    cell_into_abi(object)
}

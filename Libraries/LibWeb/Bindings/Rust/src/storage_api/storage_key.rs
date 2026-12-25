/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Storage keys, https://storage.spec.whatwg.org/#storage-keys

#[cfg(not(test))]
use core::ffi::c_void;

#[cfg(not(test))]
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

#[cfg(not(test))]
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

#[cfg(not(test))]
unsafe extern "C" {
    /// Steps 2 to 4 of obtaining a storage key, for a key whose origin is `key_origin`.
    fn web_storage_api_obtain_a_storage_key(
        key_origin: &FfiOrigin,
        ctx: *mut c_void,
        on_origin: unsafe extern "C" fn(*mut c_void, *const FfiOrigin),
    ) -> bool;
}

// https://storage.spec.whatwg.org/#storage-keys
#[derive(Clone)]
pub(crate) struct StorageKey {
    // A storage key is a tuple consisting of an origin (an origin). [HTML]
    // NOTE: This is expected to change; see Client-Side Storage Partitioning https://privacycg.github.io/storage-partitioning/.
    pub(crate) origin: Origin,
}

impl PartialEq for StorageKey {
    fn eq(&self, other: &Self) -> bool {
        // To determine whether a storage key A equals storage key B, run these steps:
        // 1. If A’s origin is not same origin with B’s origin, then return false.
        // 2. Return true.
        self.origin.is_same_origin(&other.origin)
    }
}

#[cfg(not(test))]
unsafe extern "C" fn on_origin(ctx: *mut c_void, ffi_origin: *const FfiOrigin) {
    // SAFETY: ctx is the origin of the caller, and LibWeb lends the origin for the call.
    unsafe { *ctx.cast::<Option<Origin>>() = Some((*ffi_origin).to_origin()) };
}

/// https://storage.spec.whatwg.org/#obtain-a-storage-key
#[cfg(not(test))]
pub(crate) fn obtain_a_storage_key(environment: &CppEnvironmentSettingsObject) -> Option<StorageKey> {
    // 1. Let key be the result of running obtain a storage key for non-storage purposes with environment.
    let key = obtain_a_storage_key_for_non_storage_purposes(environment);

    // NB: C++ runs the remaining steps, which it also needs for an origin alone.
    let mut origin: Option<Origin> = None;
    // SAFETY: The origin of the key is lent for the call, which the origin outlives.
    FfiOrigin::with_origin(&key.origin, |key_origin| unsafe {
        web_storage_api_obtain_a_storage_key(key_origin, (&raw mut origin).cast(), on_origin)
    });
    origin.map(|origin| StorageKey { origin })
}

/// https://storage.spec.whatwg.org/#obtain-a-storage-key-for-non-storage-purposes
#[cfg(not(test))]
pub(crate) fn obtain_a_storage_key_for_non_storage_purposes(environment: &CppEnvironmentSettingsObject) -> StorageKey {
    // 1. Let origin be environment’s origin if environment is an environment settings object; otherwise environment’s
    //    creation URL’s origin.
    let origin = environment.origin();

    // 2. Return a tuple consisting of origin.
    StorageKey { origin }
}

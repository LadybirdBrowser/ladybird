/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWebView's PermissionManager reaches the permissions of a session. An origin crosses it as
//! its serialization.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::rc::Rc;

use ak::time::{Duration, UnixDateTime};

use crate::ffi_bytes::FfiBytes;
use crate::permissions::{
    EffectiveState, PermissionChange, PermissionDecision, PermissionName, PermissionStore, PromptOutcome, SiteOrigin,
    ViewId,
};
use crate::rust_panic::abort_on_panic;

#[repr(C)]
pub struct FfiSitePermission {
    pub effective_state: EffectiveState,
    pub has_decision: bool,
    /// Only of meaning if there is one.
    pub decision: PermissionDecision,
    pub dismissals: u8,
    pub decision_generation: u64,
}

/// # Safety
/// The bytes must live for the call.
unsafe fn site_origin(origin: FfiBytes) -> Option<SiteOrigin> {
    // SAFETY: The caller says so.
    SiteOrigin::from_serialized(&unsafe { origin.to_string_lossy() })
}

/// Loads the permissions of the ordinary session from the file, which they are kept in from then on.
///
/// # Safety
/// `persistence_path` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_create_for_ordinary_session(
    persistence_path: FfiBytes,
) -> *const PermissionStore {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let persistence_path = unsafe { persistence_path.to_path() };
        Rc::into_raw(PermissionStore::for_ordinary_session(persistence_path))
    })
}

/// # Safety
/// `ordinary_session` must be the store of an ordinary session, which was not destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_create_for_private_session(
    ordinary_session: *const PermissionStore,
) -> *const PermissionStore {
    abort_on_panic(|| {
        // SAFETY: The pointer came from Rc::into_raw(), whose reference stays with the caller.
        let ordinary_session = ManuallyDrop::new(unsafe { Rc::from_raw(ordinary_session) });
        Rc::into_raw(PermissionStore::for_private_session(&ordinary_session))
    })
}

/// # Safety
/// `store` must come from one of the functions that create a store, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_destroy(store: *const PermissionStore) {
    // SAFETY: The pointer came from Rc::into_raw(), whose reference the caller gives back.
    abort_on_panic(|| drop(unsafe { Rc::from_raw(store) }));
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_site_permission(
    store: &PermissionStore,
    name: PermissionName,
    origin: FfiBytes,
) -> FfiSitePermission {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let permission = store.site_permission(name, unsafe { site_origin(origin) }.as_ref());
        FfiSitePermission {
            effective_state: permission.effective_state,
            has_decision: permission.decision.is_some(),
            decision: permission.decision.unwrap_or(PermissionDecision::Block),
            dismissals: permission.dismissals,
            decision_generation: permission.decision_generation,
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_global_default(store: &PermissionStore, name: PermissionName) -> EffectiveState {
    abort_on_panic(|| store.global_default(name))
}

/// Hands `on_state` the state of each of the origins, by its index, for each permission that it has another state for
/// than the global default. Returns the revision that these are of.
///
/// # Safety
/// `origins` must point to `origin_count` origins, which lend their bytes for the call, and `on_state` must accept
/// `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_snapshot(
    store: &PermissionStore,
    origins: *const FfiBytes,
    origin_count: usize,
    context: *mut c_void,
    on_state: unsafe extern "C" fn(
        context: *mut c_void,
        origin_index: usize,
        name: PermissionName,
        state: EffectiveState,
    ),
) -> u64 {
    abort_on_panic(|| {
        // SAFETY: The caller lends the origins.
        for (index, &origin) in unsafe { ak::slice_from_raw_parts(origins, origin_count) }
            .iter()
            .enumerate()
        {
            // SAFETY: The caller lends the bytes.
            let origin = unsafe { site_origin(origin) };
            for name in PermissionName::ALL {
                let state = store.site_permission(name, origin.as_ref()).effective_state;
                if state != store.global_default(name) {
                    // SAFETY: The caller gives a callback that takes the context.
                    unsafe { on_state(context, index, name, state) };
                }
            }
        }
        store.revision()
    })
}

/// Hands `on_decision` each decision that the session holds itself for the permission.
///
/// # Safety
/// `on_decision` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_site_decisions(
    store: &PermissionStore,
    name: PermissionName,
    context: *mut c_void,
    on_decision: unsafe extern "C" fn(context: *mut c_void, origin: FfiBytes, decision: PermissionDecision),
) {
    abort_on_panic(|| {
        for (origin, decision) in store.site_decisions(name) {
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_decision(context, FfiBytes::from_slice(origin.as_str().as_bytes()), decision) };
        }
    });
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_set_decision(
    store: &PermissionStore,
    name: PermissionName,
    origin: FfiBytes,
    decision: Option<&PermissionDecision>,
) -> PermissionChange {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| store.set_decision(name, unsafe { site_origin(origin) }.as_ref(), decision.copied()))
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_reset_origin(
    store: &PermissionStore,
    origin: FfiBytes,
) -> PermissionChange {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| store.reset_origin(unsafe { site_origin(origin) }.as_ref()))
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_record_prompt_outcome(
    store: &PermissionStore,
    name: PermissionName,
    origin: FfiBytes,
    outcome: PromptOutcome,
) -> PermissionChange {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| store.record_prompt_outcome(name, unsafe { site_origin(origin) }.as_ref(), outcome))
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_set_view_presence(
    store: &PermissionStore,
    view_id: u64,
    origin: FfiBytes,
    is_visible: bool,
) -> PermissionChange {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| store.set_view_presence(ViewId(view_id), unsafe { site_origin(origin) }, is_visible))
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_remove_view(store: &PermissionStore, view_id: u64) -> PermissionChange {
    abort_on_panic(|| store.remove_view(ViewId(view_id)))
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_set_global_default(
    store: &PermissionStore,
    name: PermissionName,
    global_default: EffectiveState,
) -> PermissionChange {
    abort_on_panic(|| store.set_global_default(name, global_default))
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_set_os_denies_geolocation(
    store: &PermissionStore,
    denies: bool,
) -> PermissionChange {
    abort_on_panic(|| store.set_os_denies_geolocation(denies))
}

/// Sets when `webview_permissions_run_expiry()` next has something to expire, in nanoseconds since the Unix epoch.
/// Returns false if nothing is to expire.
#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_next_deadline(store: &PermissionStore, nanoseconds: &mut i64) -> bool {
    abort_on_panic(|| {
        let deadline = store.next_deadline().map(UnixDateTime::nanoseconds_since_epoch);
        *nanoseconds = deadline.unwrap_or(0);
        deadline.is_some()
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_permissions_run_expiry(store: &PermissionStore) -> PermissionChange {
    abort_on_panic(|| store.run_expiry())
}

/// # Safety
/// `origin` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_permissions_age_origin(
    store: &PermissionStore,
    origin: FfiBytes,
    milliseconds: i64,
) -> PermissionChange {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| {
        store.age_origin(
            unsafe { site_origin(origin) }.as_ref(),
            Duration::from_milliseconds(milliseconds),
        )
    })
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the service worker interfaces, which Libraries/LibWeb/ServiceWorker/RustIntegration.cpp declares.

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Vm;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::settings_object_argument;
use crate::bindings::interface::{Ref, cell_from_abi, cell_into_abi};
use crate::dom::document::DocumentVisibilityState;
use crate::html::structured_serialize::cpp::OwnedSerializedTransferRecord;
use crate::service_worker::client::{FrameType, ServiceWorkerClientSnapshot};
use crate::service_worker::clients::{ClientType, service_worker_claim_finished, service_worker_clients_matched};
use crate::service_worker::navigation_preload_manager::navigation_preload_settled;
use crate::service_worker::service_worker::{
    ServiceWorker, ServiceWorkerState, get_the_service_worker_object, service_worker_state_changed,
};
use crate::service_worker::service_worker_container::{
    ServiceWorkerJobResult, add_client_message, answered_request, enable_client_message_queue,
    notify_controller_change, service_worker_job_settled, service_worker_ready,
    service_worker_registration_lookup_finished,
};
use crate::service_worker::service_worker_registration::get_the_service_worker_registration_object;
use crate::service_worker::service_worker_registration::{
    ServiceWorkerRegistrationSlot, ServiceWorkerUpdateViaCache, service_worker_registration_state_changed,
    service_worker_registration_update_via_cache_changed, service_worker_update_found,
};
use crate::service_worker::window_client::{
    ClientNavigationError, ClientNavigationOutcome, service_worker_client_navigated,
};
use crate::service_worker::{ServiceWorkerDescriptor, ServiceWorkerRegistrationSnapshot};

/// A Web::ServiceWorker::ServiceWorkerDescriptor that C++ lends, if `exists` is true.
#[repr(C)]
pub struct FfiServiceWorkerDescriptor<'a> {
    exists: bool,
    id: u64,
    script_url: ak::Span<'a, u8>,
    state: u8,
}

/// A Web::ServiceWorker::ServiceWorkerRegistrationSnapshot that C++ lends.
#[repr(C)]
pub struct FfiServiceWorkerRegistrationSnapshot<'a> {
    id: u64,
    scope_url: ak::Span<'a, u8>,
    update_via_cache: u8,
    installing_worker: FfiServiceWorkerDescriptor<'a>,
    waiting_worker: FfiServiceWorkerDescriptor<'a>,
    active_worker: FfiServiceWorkerDescriptor<'a>,
}

/// A Web::ServiceWorker::ServiceWorkerClientSnapshot that C++ lends.
#[repr(C)]
pub struct FfiServiceWorkerClientSnapshot<'a> {
    id: ak::Span<'a, u8>,
    url: ak::Span<'a, u8>,
    r#type: u8,
    frame_type: u8,
    visibility_state: u8,
    focused: bool,
    ancestor_origins: ak::Span<'a, ak::Span<'a, u8>>,
}

fn string_from_abi(string: ak::Span<'_, u8>) -> String {
    String::from_utf8_lossy(string.as_slice()).into_owned()
}

pub(crate) fn descriptor_from_abi(descriptor: &FfiServiceWorkerDescriptor<'_>) -> Option<ServiceWorkerDescriptor> {
    descriptor.exists.then(|| ServiceWorkerDescriptor {
        id: descriptor.id,
        script_url: string_from_abi(descriptor.script_url),
        state: ServiceWorkerState::from_u8(descriptor.state).expect("C++ passes a ServiceWorkerState"),
    })
}

pub(crate) fn client_snapshot_from_abi(client: &FfiServiceWorkerClientSnapshot<'_>) -> ServiceWorkerClientSnapshot {
    ServiceWorkerClientSnapshot {
        id: string_from_abi(client.id),
        url: string_from_abi(client.url),
        r#type: ClientType::from_u8(client.r#type).expect("C++ passes a ClientType"),
        frame_type: FrameType::from_u8(client.frame_type).expect("C++ passes a FrameType"),
        visibility_state: match client.visibility_state {
            0 => DocumentVisibilityState::Visible,
            1 => DocumentVisibilityState::Hidden,
            _ => unreachable!("C++ passes a DocumentVisibilityState"),
        },
        focused: client.focused,
        ancestor_origins: client
            .ancestor_origins
            .as_slice()
            .iter()
            .map(|origin| string_from_abi(*origin))
            .collect(),
    }
}

fn snapshot_from_abi(snapshot: &FfiServiceWorkerRegistrationSnapshot<'_>) -> ServiceWorkerRegistrationSnapshot {
    ServiceWorkerRegistrationSnapshot {
        id: snapshot.id,
        scope_url: string_from_abi(snapshot.scope_url),
        update_via_cache: ServiceWorkerUpdateViaCache::from_u8(snapshot.update_via_cache)
            .expect("C++ passes a ServiceWorkerUpdateViaCache"),
        installing_worker: descriptor_from_abi(&snapshot.installing_worker),
        waiting_worker: descriptor_from_abi(&snapshot.waiting_worker),
        active_worker: descriptor_from_abi(&snapshot.active_worker),
    }
}

/// The job of a request of this process settled. `kind` is 0 for a registration, which `registration` lends, 1 for
/// the boolean, 2 for a TypeError and 3 for a "SecurityError" DOMException.
///
/// # Safety
///
/// `registration` must be null or lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_job_settled(
    callback: NonNull<c_void>,
    kind: u8,
    registration: *const FfiServiceWorkerRegistrationSnapshot<'_>,
    boolean: bool,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let result = match kind {
        // SAFETY: The caller lends the registration.
        0 => ServiceWorkerJobResult::Registration(snapshot_from_abi(unsafe { &*registration })),
        1 => ServiceWorkerJobResult::Boolean(boolean),
        2 => ServiceWorkerJobResult::TypeError,
        3 => ServiceWorkerJobResult::SecurityError,
        _ => unreachable!("C++ passes a kind of job result"),
    };
    service_worker_job_settled(vm, request, result);
}

/// The Hub found the registrations that a request of this process asked for.
///
/// # Safety
///
/// The registrations must be lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_registration_lookup_finished(
    callback: NonNull<c_void>,
    registrations: ak::Span<'_, FfiServiceWorkerRegistrationSnapshot<'_>>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let registrations = registrations.as_slice().iter().map(snapshot_from_abi).collect();
    service_worker_registration_lookup_finished(vm, request, registrations);
}

/// The Hub set a slot of a registration to the worker, if `worker` exists, or to null.
///
/// # Safety
///
/// The worker must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_registration_state_changed(
    registration_id: u64,
    target: u8,
    worker: *const FfiServiceWorkerDescriptor<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the worker.
    let worker = unsafe { descriptor_from_abi(&*worker) };
    let target = ServiceWorkerRegistrationSlot::from_u8(target).expect("C++ passes a ServiceWorkerRegistrationSlot");
    service_worker_registration_state_changed(vm, registration_id, target, worker);
}

/// The Hub set the state of a service worker.
///
/// # Safety
///
/// The worker must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_state_changed(worker: *const FfiServiceWorkerDescriptor<'_>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the worker.
    let worker = unsafe { descriptor_from_abi(&*worker) };
    service_worker_state_changed(vm, &worker.expect("C++ passes a worker"));
}

/// The Hub found an update of a registration, which it is installing.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_update_found(registration_id: u64) {
    let vm = Vm::of_this_thread();
    service_worker_update_found(vm, registration_id);
}

/// The Hub changed the update via cache mode of a registration.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_registration_update_via_cache_changed(
    registration_id: u64,
    update_via_cache: u8,
) {
    let vm = Vm::of_this_thread();
    let update_via_cache =
        ServiceWorkerUpdateViaCache::from_u8(update_via_cache).expect("C++ passes a ServiceWorkerUpdateViaCache");
    service_worker_registration_update_via_cache_changed(vm, registration_id, update_via_cache);
}

/// The Hub found the registration that resolves a ready promise of this process.
///
/// # Safety
///
/// The registration must be null or lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_ready(
    callback: NonNull<c_void>,
    registration: *const FfiServiceWorkerRegistrationSnapshot<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    // SAFETY: The caller lends the registration, if any.
    let Some(registration) = (unsafe { registration.as_ref() }) else {
        return;
    };
    let registration = snapshot_from_abi(registration);
    service_worker_ready(vm, request, registration);
}

/// A service worker posted a message to the service worker client whose realm this is.
///
/// # Safety
///
/// The settings object must be live, the source and the origin must be lent for the call, and LibWeb
/// hands `record` over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_message_to_client(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    source: *const FfiServiceWorkerDescriptor<'_>,
    origin: ak::Span<'_, u8>,
    record: *mut c_void,
) {
    // SAFETY: The caller passes a live settings object, lends the source, and hands the record over.
    let (vm, realm, source, record) = unsafe {
        let (vm, realm) = settings_object_argument(settings_object);
        (
            vm,
            realm,
            descriptor_from_abi(&*source),
            OwnedSerializedTransferRecord::from_raw(record),
        )
    };
    add_client_message(
        vm,
        realm,
        source.expect("C++ passes a service worker"),
        string_from_abi(origin),
        record,
    );
}

/// The Hub changed the active service worker of the service worker client whose realm this is.
///
/// # Safety
///
/// The settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_notify_controller_change(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let (vm, realm) = settings_object_argument(settings_object);
    notify_controller_change(vm, realm);
}

/// Enables the client message queue of the ServiceWorkerContainer whose service worker client's realm this is.
///
/// # Safety
///
/// The settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_enable_client_message_queue(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let (vm, realm) = settings_object_argument(settings_object);
    enable_client_message_queue(vm, realm);
}

/// The ServiceWorkerRegistration object that represents the registration in the realm.
///
/// # Safety
///
/// The settings object must be live, and the registration must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_registration_object(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    registration: *const FfiServiceWorkerRegistrationSnapshot<'_>,
) -> *mut c_void {
    // SAFETY: The caller passes a live settings object, and lends the registration.
    let (vm, realm, registration) = unsafe {
        let (vm, realm) = settings_object_argument(settings_object);
        (vm, realm, snapshot_from_abi(&*registration))
    };
    cell_into_abi(get_the_service_worker_registration_object(vm, realm, &registration))
}

/// The ServiceWorker object that represents the service worker in the realm.
///
/// # Safety
///
/// The settings object must be live, and the worker must be lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_service_worker_object(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    worker: *const FfiServiceWorkerDescriptor<'_>,
) -> *mut c_void {
    // SAFETY: The caller passes a live settings object, and lends the worker.
    let (vm, realm, worker) = unsafe {
        let (vm, realm) = settings_object_argument(settings_object);
        (
            vm,
            realm,
            descriptor_from_abi(&*worker).expect("C++ passes a service worker"),
        )
    };
    cell_into_abi(get_the_service_worker_object(vm, realm, &worker))
}

/// The id of the service worker that the ServiceWorker object represents.
///
/// # Safety
///
/// `service_worker` must be the live cell of a ServiceWorker object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_id(service_worker: *mut c_void) -> u64 {
    // SAFETY: The caller passes the cell of a ServiceWorker object.
    let service_worker: Ref<ServiceWorker> = unsafe { cell_from_abi(service_worker) };
    service_worker.id()
}

/// The Hub ran the navigation preload request of this process, and gives the registration's state, which
/// `enabled` and `header_value` are, if `succeeded` is true.
///
/// # Safety
///
/// The header value must be lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_navigation_preload_settled(
    callback: NonNull<c_void>,
    succeeded: bool,
    enabled: bool,
    header_value: ak::Span<'_, u8>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let state = succeeded.then(|| (enabled, header_value.as_slice().to_vec()));
    navigation_preload_settled(vm, request, state);
}

/// The Hub found the clients that a request of a Clients object of this process matches.
///
/// # Safety
///
/// The clients must be lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_clients_matched(
    callback: NonNull<c_void>,
    clients: ak::Span<'_, FfiServiceWorkerClientSnapshot<'_>>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let clients = clients.as_slice().iter().map(client_snapshot_from_abi).collect();
    service_worker_clients_matched(vm, request, clients);
}

/// The Hub ran the substeps of a claim() of this process's service worker, or found that the worker is no longer
/// an active worker.
///
/// # Safety
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_claim_finished(callback: NonNull<c_void>, succeeded: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    service_worker_claim_finished(vm, request, succeeded);
}

/// The Hub answered a WindowClient.navigate() of this process's service worker. `error` is 0 for a navigation
/// that resolves with the client or with null, and otherwise one more than the
/// Web::ServiceWorker::ServiceWorkerJobError to reject with.
///
/// # Safety
///
/// `client` null or a client snapshot that is lent for the call.
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_client_navigated(
    callback: NonNull<c_void>,
    error: u8,
    client: *const FfiServiceWorkerClientSnapshot<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let outcome = match error {
        0 => {
            // SAFETY: The caller lends the client, if there is one, for the call.
            let client = unsafe { client.as_ref() }.map(client_snapshot_from_abi);
            ClientNavigationOutcome::Navigated(client)
        }
        2 => ClientNavigationOutcome::Rejected(ClientNavigationError::SecurityError),
        _ => ClientNavigationOutcome::Rejected(ClientNavigationError::TypeError),
    };
    service_worker_client_navigated(vm, request, outcome);
}

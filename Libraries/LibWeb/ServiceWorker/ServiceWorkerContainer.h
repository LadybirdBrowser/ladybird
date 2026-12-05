/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/ServiceWorkerContainer.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/HTML/SerializationRecords.h>
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#serviceworkercontainer-interface
// ServiceWorkerContainer is implemented in Bindings/Rust/src/service_worker/service_worker_container.rs.
class ServiceWorkerContainer final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorkerContainer, service_worker_container)

public:
    // The ServiceWorkerContainer whose service worker client is the environment settings object.
    [[nodiscard]] static GC::Ref<ServiceWorkerContainer> of_service_worker_client(HTML::EnvironmentSettingsObject&);
};

WEB_API void service_worker_job_settled(ServiceWorkerRequestId, ServiceWorkerJobResult);
WEB_API void service_worker_registration_lookup_finished(ServiceWorkerRequestId, Vector<ServiceWorkerRegistrationSnapshot>);
WEB_API void service_worker_registration_state_changed(ServiceWorkerRegistrationId, ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerDescriptor> source);
WEB_API void service_worker_state_changed(ServiceWorkerDescriptor);
WEB_API void service_worker_update_found(ServiceWorkerRegistrationId);
WEB_API void service_worker_registration_update_via_cache_changed(ServiceWorkerRegistrationId, ServiceWorkerUpdateViaCache);
WEB_API void service_worker_ready(ServiceWorkerRequestId, ServiceWorkerRegistrationSnapshot);
WEB_API void service_worker_message_to_client(HTML::EnvironmentId const& client_id, ServiceWorkerDescriptor source, URL::Origin const&, HTML::SerializedTransferRecord);
WEB_API void service_worker_controller_changed(HTML::EnvironmentId const& client_id, ServiceWorkerDescriptor controller);
WEB_API void enable_client_message_queue(HTML::EnvironmentSettingsObject&);

// https://w3c.github.io/ServiceWorker/#get-the-service-worker-object
WEB_API GC::Ref<ServiceWorker> get_the_service_worker_object(HTML::EnvironmentSettingsObject&, ServiceWorkerDescriptor const&);

// https://w3c.github.io/ServiceWorker/#get-the-service-worker-registration-object
WEB_API GC::Ref<ServiceWorkerRegistration> get_the_service_worker_registration_object(HTML::EnvironmentSettingsObject&, ServiceWorkerRegistrationSnapshot const&);

WEB_API void dispatch_lifecycle_event(ServiceWorkerGlobalScope&, ServiceWorkerLifecycleEvent, void* ctx, void (*on_finished)(void*, bool failed));
WEB_API void time_out_lifecycle_event();

// Returns the id of the event in the worker's set of extended events, or 0 if the event is not in the set.
WEB_API u64 dispatch_message_event(ServiceWorkerGlobalScope&, ServiceWorkerMessageSource const&, URL::Origin const&, HTML::SerializedTransferRecord, void* ctx, void (*on_pending_events_changed)(void*, bool has_pending_events));
WEB_API u64 dispatch_fetch_event(ServiceWorkerGlobalScope&, Fetch::Request&, ReadonlyBytes client_id, ReadonlyBytes resulting_client_id, ReadonlyBytes replaces_client_id, WebIDL::Promise* preload_response, void* ctx, void (*on_settled)(void*, u8 outcome, void* response, void* response_body_reader), void (*on_ended)(void*), void* pending_events_ctx, void (*on_pending_events_changed)(void*, bool));
WEB_API void time_out_extended_event(u64 event_id);

// The callback is called on the thread of the worker's agent, until that agent goes away.
WEB_API void set_on_extended_event_left_set(void* ctx, void (*on_extended_event_left_set)(void*, u64 event_id));

WEB_API ServiceWorkerId service_worker_id(ServiceWorker const&);
WEB_API GC::Ref<Clients> create_clients(HTML::EnvironmentSettingsObject&);
WEB_API void service_worker_clients_matched(ServiceWorkerRequestId, Vector<ServiceWorkerClientSnapshot> const&);
WEB_API void service_worker_claim_finished(ServiceWorkerRequestId, bool succeeded);
WEB_API Vector<ServiceWorkerClientSnapshot> service_worker_client_snapshots(Vector<HTML::EnvironmentId> const&);
WEB_API void navigation_preload_settled(ServiceWorkerRequestId, Optional<ServiceWorkerNavigationPreloadState> const&);

// Resolves the promise of WindowClient.navigate() with null if there is neither an error nor a window client.
WEB_API void service_worker_client_navigated(ServiceWorkerRequestId, Optional<ServiceWorkerJobError>, Optional<ServiceWorkerClientSnapshot> const&);

// Called with an error to reject the promise with, with the window client to resolve it with, or with the id of the
// navigation once it started.
using WindowClientNavigationCallback = GC::Ref<GC::Function<void(Optional<ServiceWorkerJobError>, Optional<ServiceWorkerClientSnapshot>, Optional<Utf16String> started_navigation_id)>>;
WEB_API void navigate_window_client(HTML::EnvironmentId const&, URL::URL const&, WindowClientNavigationCallback);

}

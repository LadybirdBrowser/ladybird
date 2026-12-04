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
#include <LibWebCommon/ServiceWorker/ServiceWorkerTypes.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#serviceworkercontainer-interface
// ServiceWorkerContainer is implemented in Bindings/Rust/src/service_worker/service_worker_container.rs.
class ServiceWorkerContainer final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorkerContainer, service_worker_container)

public:
    // A new ServiceWorkerContainer whose service worker client is the environment settings object.
    [[nodiscard]] static GC::Ref<ServiceWorkerContainer> create(HTML::EnvironmentSettingsObject&);
};

WEB_API void service_worker_job_settled(ServiceWorkerRequestId, ServiceWorkerJobResult);
WEB_API void service_worker_registration_lookup_finished(ServiceWorkerRequestId, Vector<ServiceWorkerRegistrationSnapshot>);
WEB_API void service_worker_registration_state_changed(ServiceWorkerRegistrationId, ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerDescriptor> source);
WEB_API void service_worker_state_changed(ServiceWorkerDescriptor);
WEB_API void service_worker_update_found(ServiceWorkerRegistrationId);
WEB_API void service_worker_ready(ServiceWorkerRequestId, ServiceWorkerRegistrationSnapshot);

WEB_API void dispatch_lifecycle_event(ServiceWorkerGlobalScope&, ServiceWorkerLifecycleEvent, void* ctx, void (*on_finished)(void*, bool failed));
WEB_API void time_out_lifecycle_event();

}

/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/ServiceWorkerRegistration.h>
#include <LibWeb/Forward.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#serviceworkerregistration-interface
// ServiceWorkerRegistration is implemented in Bindings/Rust/src/service_worker/service_worker_registration.rs.
class ServiceWorkerRegistration final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorkerRegistration, service_worker_registration)

public:
    // A new ServiceWorkerRegistration in the realm of the environment that represents the registration, with the ServiceWorker objects of
    // its installing, waiting and active workers.
    [[nodiscard]] static GC::Ref<ServiceWorkerRegistration> create(HTML::EnvironmentSettingsObject&, Registration const&, GC::Ptr<ServiceWorker> installing, GC::Ptr<ServiceWorker> waiting, GC::Ptr<ServiceWorker> active);
};

}

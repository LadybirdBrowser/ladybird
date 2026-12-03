/*
 * Copyright (c) 2024, Andrew Kaster <andrew@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/ServiceWorker.h>
#include <LibWeb/Forward.h>

namespace Web::ServiceWorker {

struct ServiceWorkerRecord;

// https://w3c.github.io/ServiceWorker/#serviceworker-interface
// ServiceWorker is implemented in Bindings/Rust/src/service_worker/service_worker.rs.
class ServiceWorker final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorker, service_worker)

public:
    // A new ServiceWorker in the realm of the environment that represents the service worker, whose state it takes.
    [[nodiscard]] static GC::Ref<ServiceWorker> create(HTML::EnvironmentSettingsObject&, ServiceWorkerRecord&);
};

}

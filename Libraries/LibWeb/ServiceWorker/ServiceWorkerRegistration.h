/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/Bindings/ServiceWorkerRegistration.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#serviceworkerregistration-interface
// ServiceWorkerRegistration is implemented in Bindings/Rust/src/service_worker/service_worker_registration.rs.
class WEB_API ServiceWorkerRegistration : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorkerRegistration, service_worker_registration)
};

}

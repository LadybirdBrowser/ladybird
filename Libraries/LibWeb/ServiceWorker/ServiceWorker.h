/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/Bindings/ServiceWorker.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#serviceworker-interface
// ServiceWorker is implemented in Bindings/Rust/src/service_worker/service_worker.rs.
class WEB_API ServiceWorker : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(ServiceWorker, service_worker)
};

}

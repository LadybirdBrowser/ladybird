/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/Clients.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#clients-interface
// Clients is implemented in Bindings/Rust/src/service_worker/clients.rs.
class WEB_API Clients : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Clients, clients)
};

}

/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/CacheStorage.h>
#include <LibWeb/Bindings/RustInterface.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
// CacheStorage is implemented in Bindings/Rust/src/service_worker/cache_storage.rs.
class CacheStorage final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CacheStorage, cache_storage)

public:
    [[nodiscard]] static GC::Ref<CacheStorage> create();
};

}

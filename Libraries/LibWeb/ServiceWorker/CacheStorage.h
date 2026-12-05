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
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>

namespace Web::ServiceWorker {

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
// CacheStorage is implemented in Bindings/Rust/src/service_worker/cache_storage.rs.
class CacheStorage final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(CacheStorage, cache_storage)

public:
    [[nodiscard]] static GC::Ref<CacheStorage> create();
};

WEB_API void cache_storage_operation_finished(u64 request_id, CacheStorageResult);

// For an agent that goes away, whose pending operations would keep roots beyond the end of its heap.
WEB_API void forget_pending_cache_storage_operations_of_this_agent();

}

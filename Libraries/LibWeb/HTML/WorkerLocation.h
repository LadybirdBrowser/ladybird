/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/WorkerLocation.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/workers.html#worker-locations
// WorkerLocation is implemented in Bindings/Rust/src/html/worker_location.rs.
class WorkerLocation final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(WorkerLocation, worker_location)

public:
    // A new WorkerLocation, whose WorkerGlobalScope object is the given one.
    [[nodiscard]] WEB_API static GC::Ref<WorkerLocation> create(WorkerGlobalScope&);
};

}

/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/WorkerNavigator.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/workers.html#workernavigator
// WorkerNavigator is implemented in Bindings/Rust/src/html/worker_navigator.rs.
class WorkerNavigator final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(WorkerNavigator, worker_navigator)

public:
    [[nodiscard]] static GC::Ref<WorkerNavigator> create(WorkerGlobalScope&);
};

}

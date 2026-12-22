/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibURL/Forward.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWebCommon/Bindings/Worker.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/workers.html#dedicated-workers-and-the-worker-interface
// Worker is implemented in Bindings/Rust/src/html/worker.rs.
class Worker final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Worker, worker)

public:
    // The WorkerAgentParent that runs the worker, or null once the worker was terminated.
    GC::Ptr<WorkerAgentParent> agent() const;
};

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
GC::Ref<WorkerAgentParent> run_a_worker(GC::Ref<DOM::EventTarget> worker, AgentType, bool extended_lifetime, URL::URL const& url, EnvironmentSettingsObject& outside_settings, GC::Ptr<MessagePort> outside_port, WorkerOptions const& options);

}

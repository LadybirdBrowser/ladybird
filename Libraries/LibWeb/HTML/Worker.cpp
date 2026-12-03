/*
 * Copyright (c) 2022, Ben Abraham <ben.d.abraham@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibURL/URL.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Worker.h>

namespace Web::HTML {

extern "C" {
// Declared in Bindings/Rust/src/html/worker.rs and Bindings/Rust/src/html/shared_worker.rs.
WorkerAgentParent* web_rust_worker_agent(Worker const*);

WorkerAgentParent* web_html_run_a_worker(DOM::EventTarget*, bool is_shared, bool extended_lifetime, URL::FFI::RustUrl const*, EnvironmentSettingsObject*, MessagePort*, FlatPtr name, Bindings::WorkerType, Bindings::RequestCredentials);
void web_html_terminate_worker_agent(WorkerAgentParent*);
}

GC::Ptr<WorkerAgentParent> Worker::agent() const
{
    return web_rust_worker_agent(this);
}

WorkerAgentParent* web_html_run_a_worker(DOM::EventTarget* worker, bool is_shared, bool extended_lifetime, URL::FFI::RustUrl const* rust_url, EnvironmentSettingsObject* outside_settings, MessagePort* outside_port, FlatPtr name, Bindings::WorkerType type, Bindings::RequestCredentials credentials)
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    WorkerOptions options;
    options.name = Utf16String::adopt_raw(name);
    options.type = type;
    options.credentials = credentials;
    return run_a_worker(*worker, is_shared ? AgentType::SharedWorker : AgentType::DedicatedWorker, extended_lifetime, url, *outside_settings, outside_port, options).ptr();
}

void web_html_terminate_worker_agent(WorkerAgentParent* agent)
{
    agent->terminate();
}

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
GC::Ref<WorkerAgentParent> run_a_worker(GC::Ref<DOM::EventTarget> worker, AgentType agent_type, bool extended_lifetime, URL::URL const& url, EnvironmentSettingsObject& outside_settings, GC::Ptr<MessagePort> port, WorkerOptions const& options)
{
    // 1. Let is shared be true if worker is a SharedWorker object, and false otherwise.
    // NB: The caller passes the agent type that follows from it.

    // FIXME: 2. Let owner be the relevant owner to add given outside settings.

    // 3. Let unsafeWorkerCreationTime be the unsafe shared current time.

    // 4. Let agent be the result of obtaining a dedicated/shared worker agent given outside settings and is shared.
    //    Run the rest of these steps in that agent.

    // NB: Only SharedWorkerOptions has an extendedLifetime member, which the caller passes.

    // Note: This spawns a new process to act as the 'agent' for the worker.
    return WorkerAgentParent::create(url, options, extended_lifetime, port, outside_settings, worker, agent_type);
}

}

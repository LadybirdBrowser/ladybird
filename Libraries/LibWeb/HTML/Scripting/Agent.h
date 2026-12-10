/*
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/NetworkActivityObservers.h>
#include <LibGC/Root.h>
#include <LibWeb/Fetch/Infrastructure/FetchControllerRegistry.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/EventLoop/Task.h>
#include <LibWeb/HTML/Scripting/ScriptAbortHandle.h>

namespace Web::HTML {

class WindowOrWorkerGlobalScopeMixin;

// https://tc39.es/ecma262/#sec-agents
struct WEB_API Agent {
    AK_ALLOC_WITH_KMALLOC;

    enum class CanBlock : u8 {
        No,
        Yes,
    };

    virtual ~Agent();

    // [[CanBlock]]
    CanBlock can_block() const { return m_can_block; }

    Bindings::WrapperWorld& main_world();
    Bindings::WrapperWorld const& main_world() const;

    // The wrapper world other than the main one of the name, as that of a browser extension. Every Window of the agent
    // has a realm in it, see Bindings/Rust/src/bindings/world_realms.rs. The first call for a name creates the world,
    // which the agent keeps from then on.
    Bindings::WrapperWorld& extension_world(Utf16String const& name);

    // https://html.spec.whatwg.org/multipage/webappapis.html#window-event-loop
    // The event loop of a similar-origin window agent is known as a window event loop.
    // The event loop of a dedicated worker agent, shared worker agent, or service worker agent is known as a worker event loop.
    // And the event loop of a worklet agent is known as a worklet event loop.
    GC::Root<HTML::EventLoop> event_loop;

    // Set by whatever runs the agent's thread, before the agent fetches anything.
    RefPtr<Fetch::Engine::FetchExecutor> fetch_executor;

    NonnullRefPtr<Fetch::Engine::NetworkActivityObservers> network_activity_observers { Fetch::Engine::NetworkActivityObservers::create() };

    Fetch::Infrastructure::FetchControllerRegistry fetch_controller_registry;

    // https://w3c.github.io/web-locks/#lock-task-queue
    RefPtr<ParallelQueue> lock_task_queue;

    virtual bool is_similar_origin_window_agent() const { return false; }

    // Only the agent's thread may call this, the first time at least. The handle is for other threads.
    NonnullRefPtr<ScriptAbortHandle> script_abort_handle();
    void detach_script_abort_handle();

protected:
    explicit Agent(CanBlock can_block)
        : m_can_block(can_block)
    {
    }

private:
    // Main-world wrapper identity is shared by all realms that can directly
    // observe each other's object graphs. For windows that boundary is the
    // similar-origin window agent, not Page; workers naturally get their own
    // worker agent and therefore their own main-world cell. Cross-origin
    // windows in one WebContent process currently share the process's
    // SimilarOriginWindowAgent; proper agent-cluster separation is future work.
    mutable GC::Root<Bindings::WrapperWorld> m_main_world;

    HashMap<Utf16String, GC::Root<Bindings::WrapperWorld>> m_extension_worlds;

    RefPtr<ScriptAbortHandle> m_script_abort_handle;

    CanBlock m_can_block { CanBlock::No };
};

// The agent of the current thread, which has one if it runs any web code at all.
WEB_API Agent& surrounding_agent();

// NB: Whatever creates the agent of a thread gives the thread the agent, and takes it back when it shuts the agent
//     down. The agent of the window agent's thread lives as long as the process does.
void set_surrounding_agent(NonnullOwnPtr<Agent>);
NonnullOwnPtr<Agent> take_surrounding_agent();

Agent& relevant_agent(DOM::Node const&);
Agent& relevant_agent(WindowOrWorkerGlobalScopeMixin const&);
Agent& relevant_agent(EnvironmentSettingsObject const&);

}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Queue.h>
#include <AK/ThreadSafeWeakable.h>
#include <LibFetch/Export.h>
#include <LibFetch/Fetch/Engine/EngineCommand.h>
#include <LibFetch/Fetch/Engine/EngineCommandSink.h>
#include <LibFetch/Fetch/Engine/FetchExecutorServices.h>

namespace Web::Fetch::Engine {

class FetchEngineRecords;

// Commands reach the engine on its thread, in posting order, and never after shutdown.
class FETCH_API FetchExecutor : public AtomicRefCounted<FetchExecutor>
    , public ThreadSafeWeakable<FetchExecutor> {
public:
    virtual ~FetchExecutor();

    void post(EngineCommand);

    // Runs work of the engine's own on the engine's thread, after the commands posted before it, unless the executor
    // shuts down first.
    void defer(Badge<FetchEngineRecords>, Function<void()>);

    // Drops every command and deferred work that has not started running; one that has started completes.
    void shutdown();

    // Lets go of what the fetches load their network requests through, which can hold roots to cells of the agent's heap.
    // Called on the engine's thread after shutdown, once nothing runs the fetches on.
    void release_network_loaders();

    [[nodiscard]] KnownHSTSHostProvider& known_hsts_host_provider() const;
    [[nodiscard]] AuthenticationEntries& authentication_entries() const { return m_services.authentication_entries; }
    [[nodiscard]] Infrastructure::PreflightCache& preflight_cache() const { return m_services.preflight_cache; }

protected:
    FetchExecutor(FetchExecutorServices, NonnullOwnPtr<EngineCommandSink>);

    FetchExecutorServices const& services() const { return m_services; }

    // Answers false if the task can never run, as the loop it would run on is gone.
    virtual bool post_task(Function<void()>) = 0;

private:
    using PendingWork = Variant<EngineCommand, Function<void()>>;

    void enqueue(PendingWork);
    void run_pending_work();
    void drop_pending_work();

    FetchExecutorServices m_services;
    NonnullOwnPtr<EngineCommandSink> m_engine;
    Mutex m_pending_work_mutex;
    Queue<PendingWork> m_pending_work;
    u64 m_enqueued_count { 0 };
    u64 m_dequeued_count { 0 };
    Atomic<bool> m_shut_down { false };
};

}

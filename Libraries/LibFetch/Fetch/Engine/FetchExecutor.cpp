/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Engine/FetchExecutor.h>

namespace Web::Fetch::Engine {

FetchExecutor::FetchExecutor(FetchExecutorServices services, NonnullOwnPtr<EngineCommandSink> engine)
    : m_services(move(services))
    , m_engine(move(engine))
{
    m_engine->attach_to_executor(*this);
}

FetchExecutor::~FetchExecutor() = default;

void FetchExecutor::post(EngineCommand command)
{
    enqueue(move(command));
}

void FetchExecutor::defer(Badge<FetchEngineRecords>, Function<void()> work)
{
    enqueue(move(work));
}

void FetchExecutor::enqueue(PendingWork work)
{
    if (m_shut_down.load(AK::MemoryOrder::memory_order_acquire))
        return;

    // NB: A task runs every command and deferred work that was pending when it started, oldest first, and not just the
    //     one it was posted with. A task can run in a nested event loop, such as the one a sync XHR spins, while tasks
    //     posted before it still wait in the outer loop. The engine must still see the commands in posting order, and
    //     the nested loop must also run the commands it waits for. Work queued while a task runs waits for its own task.
    {
        MutexLocker locker { m_pending_work_mutex };
        m_pending_work.enqueue(move(work));
        ++m_enqueued_count;
    }

    // The task keeps the executor, and so the engine, alive until it has run or been dropped.
    auto run_pending_work = [self = NonnullRefPtr(*this)] { self->run_pending_work(); };
    if (!post_task(move(run_pending_work)))
        drop_pending_work();
}

void FetchExecutor::run_pending_work()
{
    u64 last_pending;
    {
        MutexLocker locker { m_pending_work_mutex };
        last_pending = m_enqueued_count;
    }
    for (;;) {
        Optional<PendingWork> work;
        {
            MutexLocker locker { m_pending_work_mutex };
            if (m_dequeued_count >= last_pending)
                return;
            work = m_pending_work.dequeue();
            ++m_dequeued_count;
        }
        if (m_shut_down.load(AK::MemoryOrder::memory_order_acquire))
            continue;
        auto next = work.release_value();
        next.visit(
            [&](EngineCommand& command) { m_engine->handle_command(move(command)); },
            [](Function<void()>& deferred) { deferred(); });
    }
}

void FetchExecutor::drop_pending_work()
{
    // NB: Without a loop to run on, no command or deferred work that is still pending can ever run. They are destroyed
    //     after the lock is released.
    Vector<PendingWork> pending_work;
    {
        MutexLocker locker { m_pending_work_mutex };
        pending_work.ensure_capacity(m_pending_work.size());
        while (!m_pending_work.is_empty())
            pending_work.unchecked_append(m_pending_work.dequeue());
        m_dequeued_count = m_enqueued_count;
    }
}

KnownHSTSHostProvider& FetchExecutor::known_hsts_host_provider() const
{
    return m_services.known_hsts_host_provider;
}

void FetchExecutor::shutdown()
{
    m_shut_down.store(true, AK::MemoryOrder::memory_order_release);
}

void FetchExecutor::release_network_loaders()
{
    VERIFY(m_shut_down.load(AK::MemoryOrder::memory_order_acquire));
    m_engine->release_network_loaders();
}

}

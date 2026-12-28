/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Vector.h>
#include <LibCore/EventLoop.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Transport.h>
#include <LibThreading/Thread.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWebCommon/HTML/WorkerAgentTypes.h>
#include <WebContent/Worker/ConnectionFromClient.h>
#include <WebContent/Worker/DedicatedWorkerThreadLink.h>
#include <WebContent/Worker/WorkerThread.h>

namespace WebWorker {

struct WorkerThreads {
    Mutex mutex;
    Vector<NonnullRefPtr<Core::WeakEventLoopReference>> event_loops;
};

static WorkerThreads& worker_threads()
{
    static NeverDestroyed<WorkerThreads> threads;
    return *threads;
}

static thread_local bool s_is_worker_thread { false };

static Atomic<size_t, AK::MemoryOrder::memory_order_relaxed> s_worker_thread_count { 0 };

bool is_worker_thread()
{
    return s_is_worker_thread;
}

static intptr_t run_worker_thread(IPC::ChannelEnd<WebWorkerServerEndpoint> const& worker_end, Web::HTML::AgentType agent_type, RefPtr<DedicatedWorkerThreadLink> const& dedicated_worker_thread_link)
{
    s_is_worker_thread = true;

    auto transport_or_error = worker_end.handle().create_transport();
    if (transport_or_error.is_error()) {
        dbgln("Unable to take up the transport of a worker: {}", transport_or_error.error());
        --s_worker_thread_count;
        if (dedicated_worker_thread_link)
            dedicated_worker_thread_link->report_death_to_owner();
        return 1;
    }

    Core::EventLoop event_loop;
    Web::Bindings::initialize_agent(agent_type);
    auto& agent = Web::HTML::surrounding_agent();
    agent.fetch_executor = Web::Fetch::Fetching::create_inline_fetch_executor(agent.network_activity_observers);
    // NB: Below the event loop, the stack of this thread holds only this frame and the thread's entry, whose locals are
    //     the transport, the event loop, the agent and the connection. None of those is a cell, and whatever cells they
    //     hold are rooted, so no frame that is still on the stack in the outermost turn holds the only reference to a
    //     cell. Keep it that way. See initialize_process() in WebContent's main.cpp for the main thread.
    GC::Heap::the().set_outermost_event_loop_turn_holds_no_cells(true);

    auto event_loop_reference = Core::EventLoop::current_weak();
    {
        MutexLocker locker(worker_threads().mutex);
        worker_threads().event_loops.append(event_loop_reference);
    }

    auto client = ConnectionFromClient::construct(transport_or_error.release_value(), dedicated_worker_thread_link);
    client->set_up_agent_services();
    if (dedicated_worker_thread_link)
        dedicated_worker_thread_link->attach_worker_connection(*client);

    auto exit_code = event_loop.exec();

    if (dedicated_worker_thread_link)
        dedicated_worker_thread_link->detach_worker_connection();

    {
        MutexLocker locker(worker_threads().mutex);
        worker_threads().event_loops.remove_first_matching([&](auto const& reference) { return reference.ptr() == event_loop_reference.ptr(); });
    }

    --s_worker_thread_count;
    client->shut_down_agent();
    return exit_code;
}

static ErrorOr<void> start_thread(IPC::ChannelEnd<WebWorkerServerEndpoint> worker_end, Web::HTML::AgentType agent_type, RefPtr<DedicatedWorkerThreadLink> dedicated_worker_thread_link)
{
    auto thread = TRY(Threading::Thread::try_create("WebWorker"sv, [worker_end = move(worker_end), agent_type, dedicated_worker_thread_link = move(dedicated_worker_thread_link)] {
        return run_worker_thread(worker_end, agent_type, dedicated_worker_thread_link);
    }));
    thread->set_stack_size(Web::Bindings::agent_thread_stack_size());

    ++s_worker_thread_count;
    if (auto result = thread->try_start(); result.is_error()) {
        --s_worker_thread_count;
        return result.release_error();
    }

    // NB: Nothing waits for a worker's thread: one that is stuck in a long builtin must not hold up anything else.
    thread->detach();
    return {};
}

ErrorOr<void> start_worker_thread(IPC::ChannelEnd<WebWorkerServerEndpoint> worker_end, Web::HTML::AgentType agent_type)
{
    return start_thread(move(worker_end), agent_type, nullptr);
}

ErrorOr<StartedDedicatedWorkerThread> start_dedicated_worker_thread(Web::HTML::WorkerAgentOwnerToken owner_token, Optional<Web::CompositorContextId> display_tick_context_id)
{
    if (s_worker_thread_count >= Web::HTML::maximum_worker_count)
        return Error::from_string_literal("This process already runs as many workers as it may");

    auto channel = TRY((IPC::create_channel<WebWorkerServerEndpoint, WebWorkerClientEndpoint>()));
    auto link = DedicatedWorkerThreadLink::create(owner_token, display_tick_context_id);
    TRY(start_thread(move(channel.first), Web::HTML::AgentType::DedicatedWorker, link));
    return StartedDedicatedWorkerThread { move(link), move(channel.second) };
}

void post_to_worker_threads(void (*function)(), Function<void()> on_complete)
{
    // A worker can exit without running a queued task. In that case dropping the task releases its share too.
    struct Completion final : AtomicRefCounted<Completion> {
        explicit Completion(Function<void()> callback)
            : callback(move(callback))
        {
        }
        ~Completion() { callback(); }
        Function<void()> callback;
    };
    RefPtr<Completion> completion;
    if (on_complete)
        completion = adopt_ref(*new Completion(move(on_complete)));

    MutexLocker locker(worker_threads().mutex);
    for (auto& reference : worker_threads().event_loops) {
        reference->deferred_invoke([function, completion]() mutable {
            function();
            // The event queue keeps the callback until the entire batch has run.
            completion.clear();
        });
    }
}

}

/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, kleines Filmröllchen <filmroellchen@serenityos.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Forward.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RWLock.h>
#include <AK/RefPtr.h>
#include <LibCore/Export.h>
#include <LibCore/Forward.h>

namespace Core {

class EventLoopImplementation;
class ThreadEventQueue;
class WeakEventLoopReference;

// The event loop enables asynchronous (not parallel or multi-threaded) computing by efficiently handling events from various sources.
// Event loops are most important for GUI programs, where the various GUI updates and action callbacks run on the EventLoop,
// as well as services, where asynchronous remote procedure calls of multiple clients are handled.
// Event loops, through select(), allow programs to "go to sleep" for most of their runtime until some event happens.
// EventLoop is too expensive to use in realtime scenarios (read: audio) where even the time required by a single select() system call is too large and unpredictable.
//
// There is at most one event loop per thread.
// Event loops currently handle these kinds of events:
// - Deferred invocations caused by various objects. These are just a generic way of telling the EventLoop to run some function as soon as possible at a later point.
// - Timers, which repeatedly (or once after a delay) run a function on the EventLoop. Note that timers are not super accurate.
// - Filesystem notifications, i.e. whenever a file is read from, written to, etc.
// - POSIX signals, which allow the event loop to act as a signal handler and dispatch those signals in a more user-friendly way.
// - Fork events, because the child process event loop needs to clear its events and handlers.
// - Quit events, i.e. the event loop should exit.
// Any event that the event loop needs to wait on or needs to repeatedly handle is stored in a handle, e.g. s_timers.
class CORE_API EventLoop {
    AK_MAKE_NONMOVABLE(EventLoop);
    AK_MAKE_NONCOPYABLE(EventLoop);

public:
    AK_ALLOC_WITH_KMALLOC;

    enum class WaitMode {
        WaitForEvents,
        PollForEvents,
    };

    EventLoop();
    ~EventLoop();

    // Create an event loop for the current thread and keep it alive for the rest of the program.
    static EventLoop& initialize_for_current_thread();

    // Pump the event loop until its exit is requested.
    int exec();

    // Process events, generally called by exec() in a loop.
    // This should really only be used for integrating with other event loops.
    // The wait mode determines whether pump() uses select() to wait for the next event.
    size_t pump(WaitMode = WaitMode::WaitForEvents);

    // Pump the event loop until some condition is met.
    void spin_until(Function<bool()>);

    // Runs the steps once, before the next pump of the outermost exec().
    void run_between_pumps(ESCAPING Function<void()>);

    void deferred_invoke(ESCAPING Function<void()>);

    void wake();

    void quit(int);

    bool was_exit_requested();

    // The registration functions act upon the current loop of the current thread.
    static intptr_t register_timer(EventReceiver&, AK::Duration interval, bool should_reload);
    static void unregister_timer(intptr_t timer_id);

    static void register_notifier(Badge<Notifier>, Notifier&);
    static void unregister_notifier(Badge<Notifier>, Notifier&);

    static int register_signal(int signo, ESCAPING Function<void(int)> handler);
    static void unregister_signal(int handler_id);

    // Invokes the specified handler with the exit code of the process when the process exits
    static ErrorOr<void> register_process(Process const&, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler);
    static void unregister_process(pid_t pid);

    static bool is_running();
    static EventLoop& current();
    static NonnullRefPtr<WeakEventLoopReference> current_weak();

    EventLoopImplementation& impl() { return *m_impl; }

private:
    NonnullOwnPtr<EventLoopImplementation> m_impl;
    RefPtr<WeakEventLoopReference> m_weak;
};

class StrongEventLoopReference;

class CORE_API WeakEventLoopReference : public AtomicRefCounted<WeakEventLoopReference> {
public:
    StrongEventLoopReference take();

    // Queues the function on the event loop if it still exists, and returns whether it did.
    bool deferred_invoke(ESCAPING Function<void()>);

private:
    friend class EventLoop;
    friend class StrongEventLoopReference;

    WeakEventLoopReference(EventLoop&);

    void revoke();

    EventLoop* m_event_loop;
    RWLock m_lock;
};

class CORE_API StrongEventLoopReference {
public:
    ~StrongEventLoopReference();

    bool is_alive() const;
    operator bool() const;
    EventLoop* operator*() const;
    EventLoop* operator->() const;

private:
    friend class WeakEventLoopReference;

    StrongEventLoopReference(WeakEventLoopReference&);

    WeakEventLoopReference* m_event_loop_weak;
};

CORE_API void deferred_invoke(ESCAPING Function<void()>);

}

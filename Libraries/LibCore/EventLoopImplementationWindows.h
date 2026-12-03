/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/kmalloc.h>
#include <LibCore/EventLoopImplementation.h>

namespace Core {

struct ThreadWaker;

class EventLoopManagerWindows final : public EventLoopManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    virtual ~EventLoopManagerWindows() override = default;

    virtual NonnullOwnPtr<EventLoopImplementation> make_implementation() override;

    virtual intptr_t register_timer(EventReceiver&, AK::Duration interval, bool should_reload) override;
    virtual void unregister_timer(intptr_t timer_id) override;

    virtual void register_notifier(Notifier&) override;
    virtual void unregister_notifier(Notifier&) override;

    virtual void did_post_event() override;

    virtual int register_signal(int signal_number, Function<void(int)> handler) override;
    virtual void unregister_signal(int handler_id) override;

    virtual void register_process(pid_t pid, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler) override;
    virtual ErrorOr<void> register_process(Process const&, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler) override;
    virtual void unregister_process(pid_t pid) override;
};

class EventLoopImplementationWindows final : public EventLoopImplementation {
public:
    static NonnullOwnPtr<EventLoopImplementationWindows> create() { return make<EventLoopImplementationWindows>(); }

    EventLoopImplementationWindows();
    virtual ~EventLoopImplementationWindows() override;

    virtual int exec() override;
    virtual size_t pump(PumpMode) override;
    virtual void quit(int) override;
    virtual void wake() override;

private:
    // What other threads wake this event loop through, which they may do once the thread of the loop is gone.
    NonnullRefPtr<ThreadWaker> m_waker;
};

using EventLoopManagerPlatform = EventLoopManagerWindows;

}

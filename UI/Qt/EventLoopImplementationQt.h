/*
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Badge.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/kmalloc.h>
#include <LibCore/EventLoopImplementation.h>
#include <LibCore/Handle.h>

class QAbstractEventDispatcher;
class QEvent;
class QEventLoop;
class QSocketNotifier;
#if defined(AK_OS_WINDOWS)
class QWinEventNotifier;
#endif

namespace Ladybird {

class EventLoopImplementationQt;
class EventLoopImplementationQtEventTarget;

class EventLoopManagerQt final : public Core::EventLoopManager {
public:
    AK_ALLOC_WITH_KMALLOC;

    EventLoopManagerQt();
    virtual ~EventLoopManagerQt() override;
    virtual NonnullOwnPtr<Core::EventLoopImplementation> make_implementation() override;

    virtual intptr_t register_timer(Core::EventReceiver&, AK::Duration interval, bool should_reload) override;
    virtual void unregister_timer(intptr_t timer_id) override;

    virtual void register_notifier(Core::Notifier&) override;
    virtual void unregister_notifier(Core::Notifier&) override;

    virtual void did_post_event() override;
    static bool event_target_received_event(Badge<EventLoopImplementationQtEventTarget>, QEvent* event);

    virtual int register_signal(int, Function<void(int)>) override;
    virtual void unregister_signal(int) override;

#if defined(AK_OS_WINDOWS)
    virtual ErrorOr<void> register_process(Core::Process const&, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler) override;
    virtual void unregister_process(pid_t pid) override;
#endif

    void set_main_loop_signal_notifiers(Badge<EventLoopImplementationQt>);

private:
    static void handle_signal(int);

    NonnullOwnPtr<EventLoopImplementationQtEventTarget> m_main_thread_event_target;
#if defined(AK_OS_WINDOWS)
    QWinEventNotifier* m_signal_event_notifier { nullptr };
    Core::Handle m_signal_event;
#else
    QSocketNotifier* m_signal_socket_notifier { nullptr };
    Array<Core::SocketHandle, 2> m_signal_sockets;
#endif
};

class EventLoopImplementationQt final : public Core::EventLoopImplementation {
public:
    static NonnullOwnPtr<EventLoopImplementationQt> create() { return adopt_own(*new EventLoopImplementationQt); }

    virtual ~EventLoopImplementationQt() override;

    virtual int exec() override;
    virtual void run_between_pumps(ESCAPING Function<void()>) override;
    virtual size_t pump(PumpMode) override;
    virtual void quit(int) override;
    virtual void wake() override;
    virtual bool was_exit_requested() const override;

    void set_main_loop();

private:
    friend class EventLoopManagerQt;

    EventLoopImplementationQt();
    bool is_main_loop() const { return m_main_loop; }

    NonnullOwnPtr<QEventLoop> m_event_loop;
    QAbstractEventDispatcher* m_event_dispatcher { nullptr };
    bool m_main_loop { false };
};

}

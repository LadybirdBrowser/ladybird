/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Notifier.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

#include <AK/Windows.h>

static HANDLE create_event(bool manual_reset, bool initially_set)
{
    HANDLE event = CreateEventW(nullptr, manual_reset, initially_set, nullptr);
    VERIFY(event);
    return event;
}

static void set_event_from_another_thread(HANDLE event)
{
    auto thread = Threading::Thread::construct("EventSetter"sv, [event] {
        VERIFY(SetEvent(event));
        return 0;
    });
    thread->start();
    MUST(thread->join());
}

TEST_CASE(notifier_activates_once_for_each_signal_of_an_auto_reset_event)
{
    Core::EventLoop event_loop;
    HANDLE event = create_event(false, false);

    IGNORE_USE_IN_ESCAPING_LAMBDA int activations = 0;
    RefPtr<Core::Notifier> notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    notifier->on_activation = [&] { ++activations; };

    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(activations, 0);

    for (int signal = 1; signal <= 3; ++signal) {
        set_event_from_another_thread(event);
        event_loop.spin_until([&] { return activations == signal; });
        event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
        EXPECT_EQ(activations, signal);
    }

    notifier = nullptr;
    CloseHandle(event);
}

TEST_CASE(notifier_keeps_activating_while_a_manual_reset_event_is_set)
{
    Core::EventLoop event_loop;
    HANDLE event = create_event(true, true);

    IGNORE_USE_IN_ESCAPING_LAMBDA int activations = 0;
    RefPtr<Core::Notifier> notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    notifier->on_activation = [&] {
        if (++activations == 3)
            VERIFY(ResetEvent(event));
    };

    for (int pump = 1; pump <= 3; ++pump) {
        event_loop.pump(Core::EventLoop::WaitMode::WaitForEvents);
        EXPECT_EQ(activations, pump);
    }

    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(activations, 3);

    VERIFY(SetEvent(event));
    event_loop.pump(Core::EventLoop::WaitMode::WaitForEvents);
    EXPECT_EQ(activations, 4);

    notifier = nullptr;
    CloseHandle(event);
}

TEST_CASE(notifier_disabled_after_a_signal_does_not_activate)
{
    Core::EventLoop event_loop;
    HANDLE event = create_event(false, false);

    IGNORE_USE_IN_ESCAPING_LAMBDA int activations = 0;
    RefPtr<Core::Notifier> notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    notifier->on_activation = [&] { ++activations; };

    set_event_from_another_thread(event);
    notifier->set_enabled(false);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(activations, 0);

    notifier->set_enabled(true);
    set_event_from_another_thread(event);
    event_loop.spin_until([&] { return activations == 1; });

    set_event_from_another_thread(event);
    notifier = nullptr;
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(activations, 1);

    CloseHandle(event);
}

TEST_CASE(notifier_disabled_by_its_own_activation_does_not_activate_again)
{
    Core::EventLoop event_loop;
    HANDLE event = create_event(true, true);

    IGNORE_USE_IN_ESCAPING_LAMBDA int activations = 0;
    IGNORE_USE_IN_ESCAPING_LAMBDA RefPtr<Core::Notifier> notifier = Core::Notifier::construct(Core::Notifier::Kind::WaitableObject, reinterpret_cast<uintptr_t>(event), Core::Notifier::Type::Read);
    notifier->on_activation = [&] {
        ++activations;
        notifier->set_enabled(false);
    };

    event_loop.pump(Core::EventLoop::WaitMode::WaitForEvents);
    EXPECT_EQ(activations, 1);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    event_loop.pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT_EQ(activations, 1);

    notifier = nullptr;
    CloseHandle(event);
}

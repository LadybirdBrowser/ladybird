/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGfx/MetalContext.h>
#include <LibTest/TestCase.h>

#include <pthread.h>

TEST_CASE(scheduled_work_calls_back_from_the_event_loop_of_the_calling_thread)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Core::EventLoop event_loop;
    auto metal_context = Gfx::get_metal_context();
    if (!metal_context) {
        warnln("No Metal device available, skipping");
        return;
    }

    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [&event_loop] {
        event_loop.quit(1);
    });
    timeout->start();

    auto calling_thread = pthread_self();
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> called_back { false };
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> called_back_on_calling_thread { false };
    metal_context->when_committed_work_is_scheduled([&] {
        called_back_on_calling_thread.store(pthread_equal(pthread_self(), calling_thread) != 0);
        called_back.store(true);
        event_loop.quit(0);
    });
    EXPECT(!called_back.load());

    EXPECT_EQ(event_loop.exec(), 0);
    EXPECT(called_back.load());
    EXPECT(called_back_on_calling_thread.load());
}

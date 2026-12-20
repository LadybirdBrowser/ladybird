/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Atomic.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

static Atomic<size_t> s_posts_accepted;
static Atomic<bool> s_stale_post_ran;

// NB: The poster stops on its own too, so that the first environment's teardown, which drains the queue until it's
//     empty, always ends.
static constexpr size_t max_posts = 1'000'000;

TEST_CASE(posts_for_an_ended_test_case_dont_run_in_the_next_one)
{
    RefPtr<Threading::Thread> poster;
    {
        Test::HeadlessTestEnvironment environment { "TestHeadlessTestEnvironment"sv };
        poster = Threading::Thread::construct("Poster"sv, [event_loop = Core::EventLoop::current_weak()] -> intptr_t {
            while (s_posts_accepted.load() < max_posts && event_loop->deferred_invoke([] { s_stale_post_ran = true; }))
                ++s_posts_accepted;
            return 0;
        });
        poster->start();
        while (s_posts_accepted.load() == 0)
            ;
    }
    (void)poster->join();

    Test::HeadlessTestEnvironment environment { "TestHeadlessTestEnvironment"sv };
    Core::EventLoop::current().pump(Core::EventLoop::WaitMode::PollForEvents);
    EXPECT(!s_stale_post_ran.load());
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibGC/Timer.h>
#include <LibTest/TestCase.h>

namespace {

// NB: A GC::Function captures no pointers to what is not a cell.
int s_first_callback_runs = 0;
int s_second_callback_runs = 0;
bool s_long_timer_fired = false;
bool s_short_timer_fired = false;

}

TEST_CASE(timer_can_be_started_again_from_its_callback)
{
    Core::EventLoop loop;
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto timer = GC::make_root(heap.allocate<GC::Timer>());

    timer->start(0, GC::create_function(heap, GC::captures(GC::Ref { *timer }), [](auto& timer) {
        ++s_first_callback_runs;
        timer->start(0, GC::create_function(timer->heap(), [] { ++s_second_callback_runs; }));
        EXPECT(!timer->is_timed_out());
        timer->heap().collect_garbage();
    }));

    // NB: The other timer bounds the wait, if the second callback never runs.
    auto deadline = GC::make_root(heap.allocate<GC::Timer>());
    deadline->start(2000, GC::create_function(heap, [] { }));
    loop.spin_until([&] { return s_second_callback_runs > 0 || deadline->is_timed_out(); });
    EXPECT_EQ(s_first_callback_runs, 1);
    EXPECT_EQ(s_second_callback_runs, 1);
    EXPECT(timer->is_timed_out());
    deadline->stop();
}

TEST_CASE(timer_with_a_timeout_that_does_not_fit_an_int_does_not_fire_at_once)
{
    Core::EventLoop loop;
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);
    auto long_timer = GC::make_root(heap.allocate<GC::Timer>());
    auto short_timer = GC::make_root(heap.allocate<GC::Timer>());

    // NB: The lower 32 bits of the timeout are 0.
    long_timer->start(1ull << 32, GC::create_function(heap, [] { s_long_timer_fired = true; }));
    short_timer->start(20, GC::create_function(heap, [] { s_short_timer_fired = true; }));
    loop.spin_until([] { return s_short_timer_fired; });

    EXPECT(!s_long_timer_fired);
    EXPECT(!long_timer->is_timed_out());
    long_timer->stop();
}

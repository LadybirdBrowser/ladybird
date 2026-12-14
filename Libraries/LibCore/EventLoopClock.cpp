/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <LibCore/EventLoopClock.h>

namespace Core {

namespace {

struct ControlledTime {
    MonotonicTime now;
    AK::Duration wake_latency;
    u64 id { 0 };
};

}

// The event loops of a thread arm and expire their timers against this clock. While a test controls it, it stands still
// until the test advances it, and an event loop that would sleep until a timer moves it to the timer's deadline instead,
// plus the latency with which the loop would have woken.
static thread_local Optional<ControlledTime> s_controlled_time;
static thread_local u64 s_last_controller_id;

MonotonicTime EventLoopClock::now()
{
    if (s_controlled_time.has_value())
        return s_controlled_time->now;
    return MonotonicTime::now();
}

bool EventLoopClock::is_controlled()
{
    return s_controlled_time.has_value();
}

u64 EventLoopClock::controller_id()
{
    return s_controlled_time.has_value() ? s_controlled_time->id : 0;
}

void EventLoopClock::sleep_until(MonotonicTime deadline)
{
    VERIFY(s_controlled_time.has_value());
    if (deadline > s_controlled_time->now)
        s_controlled_time->now = deadline + s_controlled_time->wake_latency;
}

ControlledEventLoopClock::ControlledEventLoopClock(AK::Duration wake_latency)
{
    VERIFY(!s_controlled_time.has_value());
    VERIFY(!wake_latency.is_negative());
    s_controlled_time = ControlledTime { MonotonicTime::now(), wake_latency, ++s_last_controller_id };
}

ControlledEventLoopClock::~ControlledEventLoopClock()
{
    s_controlled_time.clear();
}

void ControlledEventLoopClock::advance(AK::Duration duration)
{
    VERIFY(!duration.is_negative());
    s_controlled_time->now += duration;
}

}

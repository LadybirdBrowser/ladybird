/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumericLimits.h>
#include <LibCore/Timer.h>
#include <LibGC/Timer.h>

namespace GC {

GC_DEFINE_ALLOCATOR(Timer);

Timer::Timer()
    : m_timer(Core::Timer::create())
{
    // NB: This is only set once, as a callback that starts this timer again runs in it.
    m_timer->on_timeout = [this]() {
        m_timed_out = true;

        if (auto on_timeout = exchange(m_on_timeout, nullptr))
            on_timeout->function()();
    };
}

Timer::~Timer() = default;

void Timer::finalize()
{
    Base::finalize();
    stop();
}

void Timer::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_on_timeout);
}

void Timer::start(u64 timeout_ms, GC::Ref<GC::Function<void()>> on_timeout)
{
    m_on_timeout = on_timeout;
    m_timed_out = false;

    // NB: WebDriver allows timeouts of up to 2^53 - 1 milliseconds. Those that do not fit an int, of more than 24 days,
    //     are cut to the longest one that does.
    auto interval_ms = min(timeout_ms, static_cast<u64>(NumericLimits<int>::max()));
    m_timer->set_interval(AK::Duration::from_milliseconds(static_cast<i64>(interval_ms)));
    m_timer->set_single_shot(true);
    m_timer->start();
}

void Timer::restart()
{
    m_timer->restart();
}

void Timer::stop_and_fire_timeout_handler()
{
    auto on_timeout = m_on_timeout;
    stop();

    if (on_timeout)
        on_timeout->function()();
}

void Timer::stop()
{
    m_on_timeout = nullptr;
    m_timer->stop();
}

}

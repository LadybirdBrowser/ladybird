/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/Timer.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Heap.h>

namespace Web::Platform {

// The timer of Bindings/Rust/src/platform/timer.rs. It keeps the cell that it runs its steps with alive.
class Timer final : public GC::Cell {
    GC_CELL(Timer, GC::Cell);
    GC_DECLARE_ALLOCATOR(Timer);

public:
    using Steps = void (*)(void* cell, size_t data);

    Core::Timer& timer() { return m_timer; }

private:
    Timer(GC::Cell& cell, Steps steps, size_t data, bool repeating)
        : m_cell(cell)
        , m_timer(Core::Timer::create())
    {
        m_timer->set_single_shot(!repeating);
        m_timer->on_timeout = [this, steps, data] { steps(m_cell.ptr(), data); };
    }

    virtual void finalize() override
    {
        Base::finalize();
        m_timer->stop();
    }

    virtual void visit_edges(GC::Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_cell);
    }

    GC::Ref<GC::Cell> m_cell;
    NonnullRefPtr<Core::Timer> m_timer;
};

GC_DEFINE_ALLOCATOR(Timer);

extern "C" {

Timer* web_platform_timer_create(void* cell, Timer::Steps, size_t data, bool repeating);
void web_platform_timer_restart(Timer*, i64 nanoseconds);
void web_platform_timer_stop(Timer*);

Timer* web_platform_timer_create(void* cell, Timer::Steps steps, size_t data, bool repeating)
{
    return GC::Heap::the().allocate<Timer>(*static_cast<GC::Cell*>(cell), steps, data, repeating).ptr();
}

void web_platform_timer_restart(Timer* timer, i64 nanoseconds)
{
    timer->timer().restart(AK::Duration::from_nanoseconds(nanoseconds));
}

void web_platform_timer_stop(Timer* timer)
{
    timer->timer().stop();
}
}

}

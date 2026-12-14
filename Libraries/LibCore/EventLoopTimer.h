/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Time.h>
#include <AK/WeakPtr.h>
#include <AK/kmalloc.h>
#include <LibCore/EventReceiver.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibCore/TimeoutSet.h>

namespace Core {

class EventLoopTimer : public EventLoopTimeout {
public:
    AK_ALLOC_WITH_KMALLOC;

    EventLoopTimer() = default;

    void reload(MonotonicTime const& now) { m_fire_time = now + interval; }

    virtual void fire(TimeoutSet& timeout_set, MonotonicTime current_time) override
    {
        auto strong_owner = owner.strong_ref();

        if (!strong_owner)
            return;

        if (should_reload)
            schedule_next_repetition(timeout_set, interval, current_time);

        ThreadEventQueue::current().post_timer_event(strong_owner, generation);
    }

    AK::Duration interval;
    bool should_reload { false };
    WeakPtr<EventReceiver> owner;
    u64 generation { 0 };
};

}

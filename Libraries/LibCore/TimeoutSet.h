/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/BinaryHeap.h>
#include <AK/NumericLimits.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Vector.h>

namespace Core {

class TimeoutSet;

class EventLoopTimeout {
public:
    static constexpr ssize_t INVALID_INDEX = NumericLimits<ssize_t>::max();

    EventLoopTimeout() { }
    virtual ~EventLoopTimeout() = default;

    virtual void fire(TimeoutSet& timeout_set, MonotonicTime time) = 0;

    MonotonicTime fire_time() const { return m_fire_time; }

    void absolutize(Badge<TimeoutSet>, MonotonicTime current_time)
    {
        m_fire_time = current_time + m_duration;
    }

    ssize_t& index(Badge<TimeoutSet>) { return m_index; }
    void set_index(Badge<TimeoutSet>, ssize_t index) { m_index = index; }

    bool is_scheduled() const { return m_index != INVALID_INDEX; }

    void set_sequence_id(u64 id) { m_sequence_id = id; }
    u64 sequence_id() const { return m_sequence_id; }

protected:
    void schedule_next_repetition(TimeoutSet&, AK::Duration interval, MonotonicTime current_time);

    union {
        AK::Duration m_duration;
        MonotonicTime m_fire_time;
    };

private:
    ssize_t m_index = INVALID_INDEX;
    u64 m_sequence_id { 0 };
};

class TimeoutSet {
public:
    TimeoutSet() = default;

    bool is_empty() const { return m_heap.is_empty() && m_scheduled_timeouts.is_empty(); }

    Optional<MonotonicTime> next_timer_expiration()
    {
        if (!m_heap.is_empty()) {
            return m_heap.peek_min()->fire_time();
        } else {
            return {};
        }
    }

    void absolutize_relative_timeouts(MonotonicTime current_time)
    {
        for (auto timeout : m_scheduled_timeouts) {
            timeout->absolutize({}, current_time);
            m_heap.insert(timeout);
        }
        m_scheduled_timeouts.clear();
    }

    size_t fire_expired(MonotonicTime current_time)
    {
        size_t fired_count = 0;
        while (!m_heap.is_empty()) {
            auto& timeout = *m_heap.peek_min();

            if (timeout.fire_time() <= current_time) {
                ++fired_count;
                m_heap.pop_min();
                timeout.set_index({}, EventLoopTimeout::INVALID_INDEX);
                timeout.fire(*this, current_time);
            } else {
                break;
            }
        }
        return fired_count;
    }

    void schedule_relative(EventLoopTimeout* timeout)
    {
        timeout->set_sequence_id(m_next_sequence_id++);
        timeout->set_index({}, -1 - static_cast<ssize_t>(m_scheduled_timeouts.size()));
        m_scheduled_timeouts.append(timeout);
    }

    void schedule_absolute(EventLoopTimeout* timeout)
    {
        timeout->set_sequence_id(m_next_sequence_id++);
        m_heap.insert(timeout);
    }

    void unschedule(EventLoopTimeout* timeout)
    {
        if (timeout->index({}) < 0) {
            size_t i = -1 - timeout->index({});
            size_t j = m_scheduled_timeouts.size() - 1;
            VERIFY(m_scheduled_timeouts[i] == timeout);
            swap(m_scheduled_timeouts[i], m_scheduled_timeouts[j]);
            swap(m_scheduled_timeouts[i]->index({}), m_scheduled_timeouts[j]->index({}));
            (void)m_scheduled_timeouts.take_last();
        } else {
            m_heap.pop(timeout->index({}));
        }
        timeout->set_index({}, EventLoopTimeout::INVALID_INDEX);
    }

    void clear()
    {
        for (auto* timeout : m_heap.nodes_in_arbitrary_order())
            timeout->set_index({}, EventLoopTimeout::INVALID_INDEX);
        m_heap.clear();
        for (auto* timeout : m_scheduled_timeouts)
            timeout->set_index({}, EventLoopTimeout::INVALID_INDEX);
        m_scheduled_timeouts.clear();
    }

private:
    struct TimeoutFiresBefore {
        bool operator()(EventLoopTimeout* a, EventLoopTimeout* b) const
        {
            if (a->fire_time() == b->fire_time())
                return a->sequence_id() < b->sequence_id();
            return a->fire_time() < b->fire_time();
        }
    };

    struct UpdateTimeoutIndex {
        void operator()(EventLoopTimeout* timeout, size_t index) const
        {
            timeout->set_index({}, static_cast<ssize_t>(index));
        }
    };

    IntrusiveBinaryHeap<EventLoopTimeout*, TimeoutFiresBefore, UpdateTimeoutIndex, 8> m_heap;
    Vector<EventLoopTimeout*, 8> m_scheduled_timeouts;
    u64 m_next_sequence_id { 0 };
};

inline void EventLoopTimeout::schedule_next_repetition(TimeoutSet& timeout_set, AK::Duration interval, MonotonicTime current_time)
{
    MonotonicTime next_fire_time = m_fire_time + interval;
    if (next_fire_time <= current_time) {
        next_fire_time = current_time + interval;
    }
    m_fire_time = next_fire_time;
    if (next_fire_time != current_time) {
        timeout_set.schedule_absolute(this);
    } else {
        // NOTE: Unfortunately we need to treat timeouts with the zero interval in a special way.
        //       TimeoutSet::schedule_absolute for them will result in an infinite loop. TimeoutSet::schedule_relative,
        //       on the other hand, will do a correct thing of scheduling them for the next iteration of the loop.
        m_duration = {};
        timeout_set.schedule_relative(this);
    }
}

}

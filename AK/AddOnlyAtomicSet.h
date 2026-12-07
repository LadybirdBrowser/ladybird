/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Atomic.h>
#include <AK/IterationDecision.h>

namespace AK {

// A set of values other than zero that are only ever added. Any thread may add to it and read it, a signal handler
// included, since it neither allocates nor takes a lock. Adding a value when it is full is a bug.
template<typename T, size_t capacity>
class AddOnlyAtomicSet {
public:
    // Adding a value a second time does nothing.
    void add(T value)
    {
        VERIFY(value);
        for (auto& slot : m_slots) {
            T expected {};
            if (slot.compare_exchange_strong(expected, value) || expected == value)
                return;
        }
        VERIFY_NOT_REACHED();
    }

    bool contains(T value) const
    {
        auto found = false;
        for_each([&](T added) {
            found = added == value;
            return found ? IterationDecision::Break : IterationDecision::Continue;
        });
        return found;
    }

    // Calls `callback` with each value in the order they were added, until it returns IterationDecision::Break.
    template<typename Callback>
    void for_each(Callback callback) const
    {
        for (auto& slot : m_slots) {
            auto value = slot.load();
            if (!value || callback(value) == IterationDecision::Break)
                return;
        }
    }

private:
    // Values fill the slots in order, so the first empty slot follows the last value. A value is all that a reader of
    // a slot reads, so the slots need no ordering.
    Atomic<T, MemoryOrder::memory_order_relaxed> m_slots[capacity] {};
};

}

#if USING_AK_GLOBALLY
using AK::AddOnlyAtomicSet;
#endif

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/StdLibExtras.h>
#include <LibGC/Forward.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

enum class TakesOverMomentum : bool {
    No,
    Yes,
};

extern "C" {

// Defined in Bindings/Rust/src/html/navigable_scrolling/exports.rs.
// Held user input, such as a pressed key or a scrollbar thumb the compositor drags, keeps the gesture of each box it
// holds going until the hold is destroyed.
UserScrollGestureHold* web_navigable_scrolling_create_user_scroll_gesture_hold(GC::ForeignCell&, TakesOverMomentum);
void web_navigable_scrolling_destroy_user_scroll_gesture_hold(UserScrollGestureHold*);
}

// Owns a hold on the gestures of the boxes that user input holds, which goes with it.
class OwnUserScrollGestureHold {
    AK_MAKE_NONCOPYABLE(OwnUserScrollGestureHold);

public:
    OwnUserScrollGestureHold() = default;
    OwnUserScrollGestureHold(GC::ForeignCell& scrolling, TakesOverMomentum takes_over_momentum)
        : m_hold(web_navigable_scrolling_create_user_scroll_gesture_hold(scrolling, takes_over_momentum))
    {
    }
    OwnUserScrollGestureHold(OwnUserScrollGestureHold&& other)
        : m_hold(exchange(other.m_hold, nullptr))
    {
    }
    OwnUserScrollGestureHold& operator=(OwnUserScrollGestureHold&& other)
    {
        if (this != &other) {
            clear();
            m_hold = exchange(other.m_hold, nullptr);
        }
        return *this;
    }
    ~OwnUserScrollGestureHold() { clear(); }

    void clear()
    {
        if (auto* hold = exchange(m_hold, nullptr))
            web_navigable_scrolling_destroy_user_scroll_gesture_hold(hold);
    }

    UserScrollGestureHold* ptr() const { return m_hold; }
    explicit operator bool() const { return m_hold; }

private:
    UserScrollGestureHold* m_hold { nullptr };
};

}

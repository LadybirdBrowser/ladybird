/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/SwipeNavigation.h>

using Ladybird::SwipeTracker;
using Recipient = Ladybird::SwipeTracker::Recipient;

static constexpr double DISTANCE = SwipeTracker::DISTANCE_TO_NAVIGATE;

TEST_CASE(a_gesture_belongs_to_the_page_until_a_swipe_starts)
{
    SwipeTracker tracker;
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollBegin, { 0, 0 }), Recipient::Page);
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { -DISTANCE / 4, 0 }), Recipient::Page);
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { -DISTANCE / 4, 0 }), Recipient::Page);

    // The swipe starts out with how far the fingers went while the page was asked.
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
    EXPECT(tracker.goes_back());
    EXPECT_EQ(tracker.progress(), 0.5);

    // The event that tells of the lift can move the swipe too.
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollEnd, { -DISTANCE / 2, 0 }), Recipient::Swipe);
    EXPECT_EQ(tracker.progress(), 1);
    EXPECT(!tracker.is_swiping());
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 }), Recipient::Page);
}

TEST_CASE(a_swipe_goes_back_out_as_soon_as_the_fingers_turn_around)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { 10, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), false));
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { 3 * DISTANCE, 0 }), Recipient::Swipe);
    EXPECT_EQ(tracker.progress(), 1);
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { -DISTANCE / 4, 0 }), Recipient::Swipe);
    EXPECT_EQ(tracker.progress(), 0.75);
}

TEST_CASE(a_swipe_knows_that_the_fingers_turned_around_before_the_page_answered)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -3 * DISTANCE, 0 });
    (void)tracker.route_wheel_event(Qt::ScrollUpdate, { DISTANCE / 4, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.progress(), 0.75);
}

TEST_CASE(a_late_answer_of_the_page_starts_no_swipe)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    auto gesture = tracker.gesture();
    (void)tracker.route_wheel_event(Qt::ScrollEnd, { 0, 0 });
    EXPECT(!tracker.start_swipe(gesture, true));

    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    EXPECT(!tracker.start_swipe(gesture, true));
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
}

TEST_CASE(a_new_gesture_ends_a_swipe_whose_end_never_arrived)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 }), Recipient::Page);
    EXPECT(!tracker.is_swiping());
}

TEST_CASE(a_mouse_wheel_scrolls_the_page_during_a_swipe)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.route_wheel_event(Qt::NoScrollPhase, { 120, 0 }), Recipient::Page);
    EXPECT(tracker.is_swiping());
}

TEST_CASE(nothing_gets_the_rest_of_a_canceled_swipe)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
    tracker.cancel_swipe();
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { -10, 0 }), Recipient::Nobody);
    EXPECT(!tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollEnd, { 0, 0 }), Recipient::Nobody);
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 }), Recipient::Page);
}

TEST_CASE(a_gesture_canceled_before_the_page_answers_stays_with_the_page)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    tracker.cancel_swipe();
    EXPECT(!tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { -10, 0 }), Recipient::Page);
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollEnd, {}), Recipient::Page);

    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -10, 0 });
    EXPECT(tracker.start_swipe(tracker.gesture(), true));
}

TEST_CASE(a_vertical_scroll_that_begins_with_a_step_to_the_side_starts_no_swipe)
{
    SwipeTracker tracker;
    (void)tracker.route_wheel_event(Qt::ScrollBegin, { -1, 0 });
    (void)tracker.route_wheel_event(Qt::ScrollUpdate, { 0, 200 });
    EXPECT(!tracker.start_swipe(tracker.gesture(), true));
    EXPECT_EQ(tracker.route_wheel_event(Qt::ScrollUpdate, { 0, 200 }), Recipient::Page);
}

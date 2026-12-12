/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/WheelInput.h>

#include <QWheelEvent>

static Ladybird::WheelDelta delta_of_wheel_step(QPoint angle_delta, Qt::KeyboardModifiers modifiers = Qt::NoModifier)
{
    QWheelEvent event { QPointF { 10, 10 }, QPointF { 10, 10 }, QPoint {}, angle_delta, Qt::NoButton, modifiers, Qt::NoScrollPhase, false };
    return Ladybird::wheel_delta_from_qt_event(event);
}

// Qt's angle delta is positive for a wheel turned away from the user or tilted to the left, which scrolls up or left.
TEST_CASE(a_wheel_step_scrolls_the_way_the_wheel_turns)
{
    auto up = delta_of_wheel_step({ 0, 120 });
    EXPECT(up.delta.y() < 0);
    EXPECT(up.tick_120ths.y() < 0);
    EXPECT_EQ(up.delta.x(), 0);

    auto down = delta_of_wheel_step({ 0, -120 });
    EXPECT(down.delta.y() > 0);
    EXPECT(down.tick_120ths.y() > 0);

    auto left = delta_of_wheel_step({ 120, 0 });
    EXPECT(left.delta.x() < 0);
    EXPECT(left.tick_120ths.x() < 0);
    EXPECT_EQ(left.delta.y(), 0);

    auto right = delta_of_wheel_step({ -120, 0 });
    EXPECT(right.delta.x() > 0);
    EXPECT(right.tick_120ths.x() > 0);
}

TEST_CASE(shift_turns_a_vertical_wheel_step_sideways)
{
    auto down = delta_of_wheel_step({ 0, -120 }, Qt::ShiftModifier);
    auto tilted_right = delta_of_wheel_step({ -120, 0 }, Qt::ShiftModifier);
#if defined(AK_OS_MACOS)
    // macOS has already turned the step sideways, if it was going to.
    EXPECT(down.delta.y() > 0);
    EXPECT_EQ(down.delta.x(), 0);
#else
    EXPECT(down.delta.x() > 0);
    EXPECT(down.tick_120ths.x() > 0);
    EXPECT_EQ(down.delta.y(), 0);
#endif
    EXPECT(tilted_right.delta.x() > 0);
    EXPECT_EQ(tilted_right.delta.y(), 0);
}

TEST_CASE(alt_leaves_a_wheel_step_on_its_axis)
{
#if !defined(AK_OS_WINDOWS)
#    if defined(AK_OS_MACOS)
    auto down = delta_of_wheel_step({ 0, -120 }, Qt::AltModifier);
#    else
    // Qt hands over a step of a vertical wheel turned with Alt held as a sideways one.
    auto down = delta_of_wheel_step({ -120, 0 }, Qt::AltModifier);
#    endif
    EXPECT(down.delta.y() > 0);
    EXPECT(down.tick_120ths.y() > 0);
    EXPECT_EQ(down.delta.x(), 0);
#endif
}

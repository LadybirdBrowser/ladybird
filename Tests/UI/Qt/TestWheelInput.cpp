/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/WheelInput.h>

#include <QWheelEvent>

static Ladybird::WheelDelta delta_of_wheel_step(QPoint angle_delta)
{
    QWheelEvent event { QPointF { 10, 10 }, QPointF { 10, 10 }, QPoint {}, angle_delta, Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false };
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

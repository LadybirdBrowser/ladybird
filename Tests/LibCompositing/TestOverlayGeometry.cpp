/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCompositing/OverlayGeometry.h>
#include <LibTest/TestCase.h>

using namespace Compositing;

enum class TestAction : u8 {
    First,
    Second,
};

TEST_CASE(a_round_button_leaves_the_corners_of_its_bounds)
{
    OverlayButton<TestAction> round_button { .action = TestAction::First, .bounds = { 8, 8, 28, 28 }, .shape = OverlayButtonShape::Circle };
    EXPECT(round_button.contains({ 22, 22 }));
    EXPECT(round_button.contains({ 8, 22 }));
    EXPECT(round_button.contains({ 22, 35 }));
    EXPECT(!round_button.contains({ 31, 32 }));
    EXPECT(!round_button.contains({ 32, 31 }));
    EXPECT(!round_button.contains({ 8, 8 }));
    EXPECT(!round_button.contains({ 34, 10 }));

    OverlayButton<TestAction> rectangular_button { .action = TestAction::First, .bounds = { 8, 8, 28, 28 }, .shape = OverlayButtonShape::Rectangle };
    EXPECT(rectangular_button.contains({ 8, 8 }));
    EXPECT(!rectangular_button.contains({ 36, 36 }));
}

TEST_CASE(buttons_are_found_by_position)
{
    Array<OverlayButton<TestAction>, 2> buttons {
        OverlayButton<TestAction> { .action = TestAction::First, .bounds = { 0, 0, 10, 10 }, .shape = OverlayButtonShape::Rectangle },
        OverlayButton<TestAction> { .action = TestAction::Second, .bounds = { 90, 20, 10, 10 }, .shape = OverlayButtonShape::Rectangle },
    };
    EXPECT(overlay_action_at(buttons, { 5, 5 }) == TestAction::First);
    EXPECT(overlay_action_at(buttons, { 95, 25 }) == TestAction::Second);
    EXPECT(!overlay_action_at(buttons, { 50, 15 }).has_value());
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <UI/Qt/VulkanWindowGeometry.h>

TEST_CASE(swap_chain_in_view_pixels)
{
    EXPECT(Ladybird::swap_chain_size_in_view_pixels({ 1500, 900 }, 1.5, 1.5) == QSize(1500, 900));
    EXPECT(Ladybird::swap_chain_size_in_view_pixels({ 1000, 600 }, 1, 1.5) == QSize(1500, 900));
    EXPECT(Ladybird::swap_chain_size_in_view_pixels({ 2000, 1200 }, 2, 1.5) == QSize(1500, 900));
    EXPECT(Ladybird::swap_chain_size_in_view_pixels({ 750, 450 }, 1.5, 1.5) == QSize(750, 450));
}

TEST_CASE(right_overlay_starts_at_the_scaled_mask_edge)
{
    EXPECT_EQ(Ladybird::right_overlay_start(1000, 1, 1.5, 1500), 1499);
    EXPECT_EQ(Ladybird::right_overlay_start(1001, 1, 1.5, 1502), 1500);
    EXPECT_EQ(Ladybird::right_overlay_start(1000, 1, 1.5, 1200), 1200);
    EXPECT_EQ(Ladybird::right_overlay_start(1000, 0, 1.5, 1501), 1501);
    EXPECT_EQ(Ladybird::right_overlay_start(1000, 1001, 1.5, 1500), 0);
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/AnimatedImage.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TestCase.h>

TEST_CASE(short_frame_delays_in_a_mixed_animation)
{
    auto first_frame = MUST(Gfx::DecodedImageFrame::create(MUST(Gfx::Bitmap::create_shareable(Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, { 1, 1 }))));
    Compositor::AnimatedImage image(move(first_frame), { .frame_durations_in_milliseconds = { 0, 1, 5, 10, 11, 20, 70 }, .loop_count = 0, .start_time = {} });
    auto start = MonotonicTime::now();
    image.set_start_time(start);

    constexpr Array<u32, 7> frame_ends { 100, 200, 300, 400, 411, 431, 501 };
    for (u32 i = 0; i < frame_ends.size(); ++i) {
        auto end = start + AK::Duration::from_milliseconds(frame_ends[i]);
        auto before = end - AK::Duration::from_milliseconds(1);
        EXPECT_EQ(image.frame_index_at(before), i);
        EXPECT(image.next_frame_time_after(before) == end);
        EXPECT_EQ(image.frame_index_at(end), (i + 1) % frame_ends.size());
    }
    EXPECT_EQ(image.loops_completed_at(start + AK::Duration::from_milliseconds(1002)), 2u);
}

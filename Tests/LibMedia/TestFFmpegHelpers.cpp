/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibTest/TestCase.h>

static u32 plane_count_of_planar_frame_up_to(int frame_channel_count, u32 maximum_plane_count)
{
    auto const& functions = Media::FFmpeg::FFmpegFunctions::bundled();
    auto* frame = functions.av_frame_alloc();
    VERIFY(frame);
    ScopeGuard free_frame = [&] { functions.av_frame_free(&frame); };
    frame->format = AV_SAMPLE_FMT_FLTP;
    frame->nb_samples = 64;
    frame->ch_layout.order = AV_CHANNEL_ORDER_UNSPEC;
    frame->ch_layout.nb_channels = frame_channel_count;
    VERIFY(functions.av_frame_get_buffer(frame, 0) == 0);
    return Media::FFmpeg::audio_frame_plane_count_up_to(functions, *frame, maximum_plane_count);
}

TEST_CASE(planar_frames_with_fewer_planes_than_channels_are_detected)
{
    EXPECT_EQ(plane_count_of_planar_frame_up_to(1, 2), 1u);
    EXPECT_EQ(plane_count_of_planar_frame_up_to(10, 12), 10u);
}

TEST_CASE(planar_frames_with_at_least_as_many_planes_as_channels_are_accepted)
{
    EXPECT_EQ(plane_count_of_planar_frame_up_to(1, 1), 1u);
    EXPECT_EQ(plane_count_of_planar_frame_up_to(2, 1), 1u);
    EXPECT_EQ(plane_count_of_planar_frame_up_to(12, 12), 12u);
}

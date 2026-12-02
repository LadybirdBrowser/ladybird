/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibAudio/SampleSpecification.h>
#include <LibTest/TestCase.h>

TEST_CASE(standard_channel_layouts_are_named)
{
    EXPECT_EQ(ByteString::formatted("{}", Audio::ChannelMap::mono()), "mono"sv);
    EXPECT_EQ(ByteString::formatted("{}", Audio::ChannelMap::stereo()), "stereo"sv);
    EXPECT_EQ(ByteString::formatted("{}", Audio::ChannelMap::surround_5_1()), "5.1"sv);
    EXPECT_EQ(ByteString::formatted("{}", Audio::ChannelMap::surround_7_1()), "7.1"sv);
}

TEST_CASE(other_channel_layouts_list_their_channels_in_order)
{
    auto swapped_stereo = Audio::ChannelMap(Audio::Channel::FrontRight, Audio::Channel::FrontLeft);
    EXPECT_EQ(ByteString::formatted("{}", swapped_stereo), "[ FrontRight, FrontLeft ]"sv);
}

TEST_CASE(sample_rates_are_exact_in_kilohertz)
{
    auto format_rate = [](u32 sample_rate) {
        return ByteString::formatted("{}", Audio::SampleSpecification { sample_rate, Audio::ChannelMap::stereo() });
    };
    EXPECT_EQ(format_rate(48'000), "48 kHz, stereo"sv);
    EXPECT_EQ(format_rate(44'100), "44.1 kHz, stereo"sv);
    EXPECT_EQ(format_rate(22'050), "22.05 kHz, stereo"sv);
    EXPECT_EQ(format_rate(11'025), "11.025 kHz, stereo"sv);
    EXPECT_EQ(format_rate(47'999), "47.999 kHz, stereo"sv);
    EXPECT_EQ(format_rate(8'001), "8.001 kHz, stereo"sv);
    EXPECT_EQ(format_rate(500), "0.5 kHz, stereo"sv);
}

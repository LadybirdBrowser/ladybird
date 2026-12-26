/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullOwnPtr.h>
#include <AK/Vector.h>
#include <LibAudio/SampleSpecification.h>
#include <LibMediaCodecs/AudioBlock.h>
#include <LibMediaCodecs/FFmpeg/FFmpegAudioConverter.h>
#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/Limits.h>
#include <LibTest/TestCase.h>

TEST_CASE(blocks_outside_the_sample_rate_range_are_refused)
{
    auto push_block_at_sample_rate = [](u32 sample_rate) {
        auto converter = MUST(Media::FFmpeg::FFmpegAudioConverter::try_create());
        MUST(converter->set_output_sample_specification(Audio::SampleSpecification { 48'000, Audio::ChannelMap::stereo() }));
        Media::AudioBlock block;
        block.initialize(Audio::SampleSpecification { sample_rate, Audio::ChannelMap::stereo() }, 0, 1024);
        return converter->push_block(block);
    };

    EXPECT(!push_block_at_sample_rate(Media::MIN_AUDIO_SAMPLE_RATE).is_error());
    EXPECT(!push_block_at_sample_rate(Media::MAX_AUDIO_SAMPLE_RATE).is_error());
    EXPECT(push_block_at_sample_rate(1).is_error());
    EXPECT(push_block_at_sample_rate(Media::MAX_AUDIO_SAMPLE_RATE + 1).is_error());
}

TEST_CASE(output_specifications_outside_the_sample_rate_range_are_refused)
{
    auto set_output_sample_rate = [](u32 sample_rate) {
        auto converter = MUST(Media::FFmpeg::FFmpegAudioConverter::try_create());
        return converter->set_output_sample_specification(Audio::SampleSpecification { sample_rate, Audio::ChannelMap::stereo() });
    };

    EXPECT(!set_output_sample_rate(Media::MIN_AUDIO_SAMPLE_RATE).is_error());
    EXPECT(!set_output_sample_rate(Media::MAX_AUDIO_SAMPLE_RATE).is_error());
    EXPECT(set_output_sample_rate(1).is_error());
    EXPECT(set_output_sample_rate(Media::MAX_AUDIO_SAMPLE_RATE + 1).is_error());
}

TEST_CASE(top_side_speakers_are_ffmpegs_top_side_channels)
{
    auto channel_map = Audio::ChannelMap(
        Audio::Channel::FrontLeft,
        Audio::Channel::FrontRight,
        Audio::Channel::FrontCenter,
        Audio::Channel::LowFrequency,
        Audio::Channel::BackLeft,
        Audio::Channel::BackRight,
        Audio::Channel::TopSideLeft,
        Audio::Channel::TopSideRight);
    auto layout = MUST(Media::FFmpeg::FFmpegChannelLayout::from_channel_map(Media::FFmpeg::FFmpegFunctions::bundled(), channel_map));
    EXPECT_EQ(layout.layout().order, AV_CHANNEL_ORDER_NATIVE);
    if (layout.layout().order != AV_CHANNEL_ORDER_NATIVE)
        return;
    EXPECT_EQ(layout.layout().u.mask, AV_CH_LAYOUT_5POINT1_BACK | AV_CH_TOP_SIDE_LEFT | AV_CH_TOP_SIDE_RIGHT);
    EXPECT_EQ(TRY_OR_FAIL(layout.to_channel_map()), channel_map);
}

TEST_CASE(stereo_converts_into_a_layout_with_top_side_speakers)
{
    auto layout_with_top_side_speakers = Audio::ChannelMap(
        Audio::Channel::FrontLeft,
        Audio::Channel::FrontRight,
        Audio::Channel::FrontCenter,
        Audio::Channel::LowFrequency,
        Audio::Channel::BackLeft,
        Audio::Channel::BackRight,
        Audio::Channel::TopSideLeft,
        Audio::Channel::TopSideRight);
    auto converter = MUST(Media::FFmpeg::FFmpegAudioConverter::try_create());
    MUST(converter->set_output_sample_specification(Audio::SampleSpecification { 48'000, layout_with_top_side_speakers }));

    constexpr size_t frame_count = 480;
    constexpr float front_left_sample = 0.5f;
    constexpr float front_right_sample = -0.25f;
    Media::AudioBlock stereo_block;
    stereo_block.initialize(Audio::SampleSpecification { 48'000, Audio::ChannelMap::stereo() }, 0, frame_count);
    for (size_t frame = 0; frame < frame_count; frame++) {
        stereo_block.set_sample(0, frame, front_left_sample);
        stereo_block.set_sample(1, frame, front_right_sample);
    }
    MUST(converter->push_block(stereo_block));

    Media::AudioBlock converted_block;
    MUST(converter->retrieve_block(converted_block));
    EXPECT_EQ(converted_block.sample_specification().channel_map(), layout_with_top_side_speakers);
    EXPECT_EQ(converted_block.frame_count(), frame_count);
    for (size_t frame = 0; frame < converted_block.frame_count(); frame++) {
        EXPECT_APPROXIMATE(converted_block.sample(0, frame), front_left_sample);
        EXPECT_APPROXIMATE(converted_block.sample(1, frame), front_right_sample);
        for (size_t channel = 2; channel < converted_block.channel_count(); channel++)
            EXPECT_EQ(converted_block.sample(channel, frame), 0.0f);
    }
}

TEST_CASE(a_channel_map_ending_in_one_unknown_channel_becomes_a_custom_layout)
{
    auto channel_map = Audio::ChannelMap(Audio::Channel::FrontLeft, Audio::Channel::FrontRight, Audio::Channel::Unknown);
    auto layout = MUST(Media::FFmpeg::FFmpegChannelLayout::from_channel_map(Media::FFmpeg::FFmpegFunctions::bundled(), channel_map));
    EXPECT_EQ(layout.layout().order, AV_CHANNEL_ORDER_CUSTOM);
    EXPECT_EQ(layout.layout().nb_channels, 3);
    if (layout.layout().order != AV_CHANNEL_ORDER_CUSTOM || layout.layout().nb_channels != 3)
        return;
    EXPECT_EQ(layout.layout().u.map[0].id, AV_CHAN_FRONT_LEFT);
    EXPECT_EQ(layout.layout().u.map[1].id, AV_CHAN_FRONT_RIGHT);
    EXPECT_EQ(layout.layout().u.map[2].id, AV_CHAN_UNKNOWN);
}

static constexpr size_t test_frame_count = 128;

static float test_sample(size_t channel)
{
    return 0.125f * static_cast<float>(channel + 1);
}

static Media::AudioBlock block_with_a_level_per_channel(Audio::ChannelMap const& channel_map)
{
    Media::AudioBlock block;
    block.initialize(Audio::SampleSpecification { 48'000, channel_map }, 0, test_frame_count);
    for (size_t frame = 0; frame < test_frame_count; frame++) {
        for (size_t channel = 0; channel < block.channel_count(); channel++)
            block.set_sample(channel, frame, test_sample(channel));
    }
    return block;
}

static Media::AudioBlock convert(Media::FFmpeg::FFmpegAudioConverter& converter, Media::AudioBlock const& block)
{
    MUST(converter.push_block(block));
    Media::AudioBlock converted_block;
    MUST(converter.retrieve_block(converted_block));
    return converted_block;
}

static Media::AudioBlock convert(Audio::ChannelMap const& input_map, Audio::ChannelMap const& output_map)
{
    auto converter = MUST(Media::FFmpeg::FFmpegAudioConverter::try_create());
    MUST(converter->set_output_sample_specification(Audio::SampleSpecification { 48'000, output_map }));
    return convert(*converter, block_with_a_level_per_channel(input_map));
}

static Audio::ChannelMap channels_in_no_known_position(size_t channel_count)
{
    Vector<Audio::Channel, Audio::ChannelMap::capacity()> channels;
    channels.resize(channel_count);
    channels.fill(Audio::Channel::Unknown);
    return Audio::ChannelMap(channels);
}

static void expect_same_samples(Media::AudioBlock const& block, Media::AudioBlock const& expected_block)
{
    EXPECT_EQ(block.channel_count(), expected_block.channel_count());
    EXPECT_EQ(block.frame_count(), expected_block.frame_count());
    if (block.channel_count() != expected_block.channel_count() || block.frame_count() != expected_block.frame_count())
        return;
    for (size_t frame = 0; frame < block.frame_count(); frame++) {
        for (size_t channel = 0; channel < block.channel_count(); channel++)
            EXPECT_APPROXIMATE(block.sample(channel, frame), expected_block.sample(channel, frame));
    }
}

static void expect_conversion_by_channel_index(Audio::ChannelMap const& input_map, Audio::ChannelMap const& output_map)
{
    auto converted_block = convert(input_map, output_map);
    EXPECT_EQ(converted_block.sample_specification().channel_map(), output_map);
    EXPECT_EQ(converted_block.frame_count(), test_frame_count);
    for (size_t frame = 0; frame < converted_block.frame_count(); frame++) {
        for (size_t channel = 0; channel < converted_block.channel_count(); channel++) {
            auto expected = channel < input_map.channel_count() ? test_sample(channel) : 0.0f;
            EXPECT_APPROXIMATE(converted_block.sample(channel, frame), expected);
        }
    }
}

TEST_CASE(a_layout_libswresample_cant_remix_converts_as_the_default_layout_for_its_channel_count)
{
    auto one_back_speaker = Audio::ChannelMap(
        Audio::Channel::FrontLeft,
        Audio::Channel::FrontRight,
        Audio::Channel::FrontCenter,
        Audio::Channel::LowFrequency,
        Audio::Channel::BackLeft);
    auto partly_known = Audio::ChannelMap(Audio::Channel::FrontLeft, Audio::Channel::FrontRight, Audio::Channel::Unknown);
    auto back_speakers_only = Audio::ChannelMap(Audio::Channel::BackLeft, Audio::Channel::BackRight);
    auto side_speakers_only = Audio::ChannelMap(Audio::Channel::SideLeft, Audio::Channel::SideRight);
    auto left_and_center = Audio::ChannelMap(Audio::Channel::FrontLeft, Audio::Channel::FrontCenter);
    for (auto const& input_map : { one_back_speaker, partly_known, back_speakers_only, side_speakers_only, left_and_center, channels_in_no_known_position(3), channels_in_no_known_position(5), channels_in_no_known_position(7) }) {
        auto default_map = Audio::ChannelMap::default_for_channel_count(input_map.channel_count());
        for (auto const& output_map : { Audio::ChannelMap::stereo(), Audio::ChannelMap::surround_5_1() })
            expect_same_samples(convert(input_map, output_map), convert(default_map, output_map));
    }

    expect_same_samples(convert(Audio::ChannelMap::stereo(), partly_known), convert(Audio::ChannelMap::stereo(), Audio::ChannelMap::surround_3_0()));
}

TEST_CASE(channels_in_no_known_position_beyond_eight_convert_by_channel_index)
{
    for (size_t channel_count : { 9uz, Audio::ChannelMap::capacity() }) {
        expect_conversion_by_channel_index(channels_in_no_known_position(channel_count), Audio::ChannelMap::stereo());
        expect_conversion_by_channel_index(channels_in_no_known_position(channel_count), Audio::ChannelMap::surround_5_1());
        expect_conversion_by_channel_index(Audio::ChannelMap::stereo(), channels_in_no_known_position(channel_count));
    }
}

TEST_CASE(a_conversion_by_channel_index_leaves_later_conversions_remixed_by_position)
{
    auto converter = MUST(Media::FFmpeg::FFmpegAudioConverter::try_create());
    MUST(converter->set_output_sample_specification(Audio::SampleSpecification { 48'000, Audio::ChannelMap::stereo() }));
    (void)convert(*converter, block_with_a_level_per_channel(channels_in_no_known_position(9)));

    // Only the center channel has a level, so only a remix by position puts any of it in the front channels.
    Media::AudioBlock center_only;
    center_only.initialize(Audio::SampleSpecification { 48'000, Audio::ChannelMap::surround_5_1() }, 0, test_frame_count);
    for (size_t frame = 0; frame < test_frame_count; frame++)
        center_only.set_sample(2, frame, 0.5f);
    auto converted_block = convert(*converter, center_only);
    EXPECT(converted_block.frame_count() > 0);
    for (size_t frame = 0; frame < converted_block.frame_count(); frame++) {
        EXPECT(converted_block.sample(0, frame) > 0.1f);
        EXPECT(converted_block.sample(1, frame) > 0.1f);
    }
}

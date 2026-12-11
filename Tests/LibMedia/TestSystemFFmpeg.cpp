/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>

#include "TestMediaCommon.h"

// The bundled libavcodec stands in for a system one; the loader treats it like any other.
static NonnullOwnPtr<Media::FFmpeg::SystemFFmpeg> load_bundled_library()
{
    return MUST(Media::FFmpeg::SystemFFmpeg::try_load(LADYBIRD_BUNDLED_LIBAVCODEC_PATH ""sv));
}

TEST_CASE(loaded_library_reports_its_major_and_decoders)
{
    auto library = load_bundled_library();
    EXPECT(library->major() >= 60u);
    EXPECT(library->has_decoder(Media::CodecID::VP9));
    EXPECT(!library->provides_decoder_missing_from_bundle());
}

TEST_CASE(a_missing_library_is_an_error)
{
    auto result = Media::FFmpeg::SystemFFmpeg::try_load("libavcodec-that-does-not-exist.so"sv);
    EXPECT(result.is_error());
    EXPECT_EQ(result.error().category(), Media::DecoderErrorCategory::NotImplemented);
}

static void expect_custom_channel_layout_round_trips(Media::FFmpeg::FFmpegFunctions const& functions)
{
    // Out of native order, so this needs a custom layout.
    auto channel_map = Audio::ChannelMap(Audio::Channel::FrontRight, Audio::Channel::FrontLeft, Audio::Channel::LowFrequency);
    auto layout = TRY_OR_FAIL(Media::FFmpeg::FFmpegChannelLayout::from_channel_map(functions, channel_map));
    EXPECT_EQ(layout.layout().order, AV_CHANNEL_ORDER_CUSTOM);
    EXPECT_EQ(layout.layout().nb_channels, 3);
    for (int i = 0; i < layout.layout().nb_channels; i++)
        EXPECT_EQ(layout.layout().u.map[i].name[0], '\0');
    EXPECT_EQ(TRY_OR_FAIL(layout.to_channel_map()), channel_map);
}

TEST_CASE(custom_channel_layouts_round_trip_through_the_loaded_library)
{
    auto library = load_bundled_library();
    expect_custom_channel_layout_round_trips(library->functions());

    Media::FFmpeg::SystemFFmpeg::load();
    if (auto const* system_library = Media::FFmpeg::SystemFFmpeg::the())
        expect_custom_channel_layout_round_trips(system_library->functions());
}

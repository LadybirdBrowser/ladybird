/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/YUVData.h>
#include <LibMediaCodecs/Codecs/RawYUV.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibMediaCodecs/RawYUVVideoDecoder.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoFrameMetadata.h>
#include <LibTest/TestCase.h>

static Media::Codecs::RawYUVFormat format_of_size(int width, int height)
{
    return {
        .size = { width, height },
        .bit_depth = 8,
        .subsampling = Media::Subsampling::yuv420(),
        .cicp = { Media::ColorPrimaries::BT709, Media::TransferCharacteristics::BT709, Media::MatrixCoefficients::BT709, Media::VideoFullRangeFlag::Studio },
    };
}

TEST_CASE(raw_yuv_configuration_round_trips)
{
    auto format = format_of_size(64, 36);
    auto parsed = TRY_OR_FAIL(Media::Codecs::RawYUVFormat::from_configuration(format.to_configuration().span()));
    EXPECT(parsed == format);

    auto configuration = format.to_configuration();
    EXPECT(Media::Codecs::RawYUVFormat::from_configuration(configuration.span().trim(14)).is_error());
    configuration[0] = 0;
    configuration[1] = 0;
    EXPECT(Media::Codecs::RawYUVFormat::from_configuration(configuration.span()).is_error());
}

// Planes filled with the given values, laid out as the format's frames are.
static FixedArray<u8> planes_of(Media::Codecs::RawYUVFormat const& format, u8 luma, u8 chroma)
{
    auto layout = MUST(Media::frame_plane_layout(format.size, format.bit_depth, format.subsampling));
    auto data = MUST(FixedArray<u8>::create(layout.total_byte_count));
    data.span().slice(0, layout.y_size).fill(luma);
    data.span().slice(layout.u_offset, layout.u_size).fill(chroma);
    data.span().slice(layout.v_offset, layout.v_size).fill(chroma);
    return data;
}

TEST_CASE(raw_yuv_frames_decode_to_their_planes)
{
    auto format = format_of_size(64, 36);
    auto decoder = TRY_OR_FAIL(Media::RawYUVVideoDecoder::create(Media::CodecID::RawYUV, format.to_configuration().span()));
    Media::CodedFrame coded_frame { Media::CodecID::RawYUV, AK::Duration::from_milliseconds(500), AK::Duration::from_milliseconds(500), AK::Duration::from_milliseconds(33), Media::FrameFlags::Keyframe, planes_of(format, 200, 50) };
    TRY_OR_FAIL(decoder->receive_coded_data(coded_frame, Media::DecodeIntent::Output));
    EXPECT(decoder->has_any_decode_in_progress());

    auto frame = TRY_OR_FAIL(decoder->take_next_output({}));
    EXPECT_EQ(frame->timestamp(), AK::Duration::from_milliseconds(500));
    EXPECT_EQ(frame->size(), Gfx::Size<u32>(64, 36));
    EXPECT_EQ(frame->cicp().matrix_coefficients(), Media::MatrixCoefficients::BT709);
    auto planes = frame->yuv_data();
    EXPECT(planes.has_value());
    EXPECT(all_of(planes->y_data(), [](u8 value) { return value == 200; }));
    EXPECT(all_of(planes->u_data(), [](u8 value) { return value == 50; }));
    EXPECT(all_of(planes->v_data(), [](u8 value) { return value == 50; }));

    auto none_left = decoder->take_next_output({});
    EXPECT(none_left.is_error());
    EXPECT_EQ(none_left.error().category(), Media::DecoderErrorCategory::NeedsMoreInput);
}

TEST_CASE(a_raw_yuv_frame_without_data_is_black)
{
    auto format = format_of_size(64, 36);
    auto decoder = TRY_OR_FAIL(Media::RawYUVVideoDecoder::create(Media::CodecID::RawYUV, format.to_configuration().span()));
    Media::CodedFrame coded_frame { Media::CodecID::RawYUV, {}, {}, AK::Duration::from_milliseconds(33), Media::FrameFlags::Keyframe, FixedArray<u8> {} };
    TRY_OR_FAIL(decoder->receive_coded_data(coded_frame, Media::DecodeIntent::Output));

    auto planes = TRY_OR_FAIL(decoder->take_next_output({}))->yuv_data();
    EXPECT(planes.has_value());
    // Studio range puts black at 16, and chroma that adds no colour at 128.
    EXPECT(all_of(planes->y_data(), [](u8 value) { return value == 16; }));
    EXPECT(all_of(planes->u_data(), [](u8 value) { return value == 128; }));
    EXPECT(all_of(planes->v_data(), [](u8 value) { return value == 128; }));
}

TEST_CASE(raw_yuv_frames_follow_a_new_configuration)
{
    auto decoder = TRY_OR_FAIL(Media::RawYUVVideoDecoder::create(Media::CodecID::RawYUV, format_of_size(64, 36).to_configuration().span()));
    auto larger = format_of_size(128, 72);
    Media::CodedFrame coded_frame { Media::CodecID::RawYUV, {}, {}, AK::Duration::from_milliseconds(33), Media::FrameFlags::Keyframe, planes_of(larger, 200, 50), larger.to_configuration() };
    TRY_OR_FAIL(decoder->receive_coded_data(coded_frame, Media::DecodeIntent::Output));
    EXPECT_EQ(TRY_OR_FAIL(decoder->take_next_output({}))->size(), Gfx::Size<u32>(128, 72));

    // Data that doesn't fill the planes of the configuration is refused.
    Media::CodedFrame truncated { Media::CodecID::RawYUV, {}, {}, AK::Duration::from_milliseconds(33), Media::FrameFlags::Keyframe, MUST(FixedArray<u8>::create(16)) };
    EXPECT(decoder->receive_coded_data(truncated, Media::DecodeIntent::Output).is_error());
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AnonymousBuffer.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoEncoder.h>
#include <LibMediaCodecs/I420Conversion.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibTest/TestCase.h>

namespace {

struct Color {
    u8 red { 0 };
    u8 green { 0 };
    u8 blue { 0 };
};

struct Picture {
    Media::VideoFrameMetadata metadata;
    Core::AnonymousBuffer buffer;
    Gfx::YUVData planes;
};

Picture picture_to_fill(int width, int height, Media::Subsampling subsampling, Media::CodingIndependentCodePoints cicp)
{
    Media::VideoFrameMetadata metadata;
    metadata.size = { width, height };
    metadata.bit_depth = 8;
    metadata.subsampling = subsampling;
    metadata.color_metadata.cicp = cicp;
    auto layout = MUST(Media::frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling));
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(layout.total_byte_count));
    auto planes = MUST(Media::yuv_data_in_slot({ buffer.data<u8>(), buffer.size() }, metadata.size, metadata.bit_depth, metadata.subsampling, metadata.color_metadata.cicp));
    return { metadata, move(buffer), move(planes) };
}

// Planes of green, blue and red in shared memory, as the media server gives a captured canvas to an encoder.
Picture rgb_picture_of(int width, int height, Color color)
{
    auto picture = picture_to_fill(width, height, Media::Subsampling::yuv444(), { Media::ColorPrimaries::BT709, Media::TransferCharacteristics::SRGB, Media::MatrixCoefficients::Identity, Media::VideoFullRangeFlag::Full });
    picture.planes.y_data().fill(color.green);
    picture.planes.u_data().fill(color.blue);
    picture.planes.v_data().fill(color.red);
    return picture;
}

Picture i420_picture_of(int width, int height, Color color)
{
    auto rgb = rgb_picture_of(width, height, color);
    auto picture = picture_to_fill(width, height, Media::Subsampling::yuv420(), { Media::ColorPrimaries::BT709, Media::TransferCharacteristics::SRGB, Media::MatrixCoefficients::BT601, Media::VideoFullRangeFlag::Studio });
    auto bytes_per_row = static_cast<size_t>(width);
    auto bytes_per_chroma_row = (bytes_per_row + 1) / 2;
    Media::write_rgb_planes_as_i420(rgb.metadata.size, rgb.planes.y_data().data(), rgb.planes.u_data().data(), rgb.planes.v_data().data(),
        { { picture.planes.y_data().data(), bytes_per_row }, { picture.planes.u_data().data(), bytes_per_chroma_row }, { picture.planes.v_data().data(), bytes_per_chroma_row } });
    return picture;
}

void expect_planes(Gfx::YUVData const& planes, u8 y, u8 u, u8 v)
{
    for (auto sample : planes.y_data())
        EXPECT_EQ(sample, y);
    for (auto sample : planes.u_data())
        EXPECT_EQ(sample, u);
    for (auto sample : planes.v_data())
        EXPECT_EQ(sample, v);
}

}

TEST_CASE(colors_become_limited_range_bt601)
{
    // White, black and red, as ITU-R BT.601 has them in limited range.
    auto white = i420_picture_of(4, 4, { 255, 255, 255 });
    expect_planes(white.planes, 235, 128, 128);
    auto black = i420_picture_of(4, 4, { 0, 0, 0 });
    expect_planes(black.planes, 16, 128, 128);
    auto red = i420_picture_of(4, 4, { 255, 0, 0 });
    expect_planes(red.planes, 82, 90, 240);
}

TEST_CASE(pictures_of_odd_size_round_their_chroma_up)
{
    auto picture = i420_picture_of(5, 3, { 255, 0, 0 });
    EXPECT_EQ(picture.planes.y_data().size(), 15u);
    EXPECT_EQ(picture.planes.u_data().size(), 6u);
    EXPECT_EQ(picture.planes.v_data().size(), 6u);
    expect_planes(picture.planes, 82, 90, 240);
}

TEST_CASE(vp8_frames_follow_from_a_keyframe_and_keyframes_come_when_asked_for)
{
    auto encoder = MUST(Media::FFmpeg::FFmpegVideoEncoder::try_create(Media::CodecID::VP8, 64, 36, 200'000));
    auto rgb_picture = rgb_picture_of(64, 36, { 255, 0, 0 });
    auto i420_picture = i420_picture_of(64, 36, { 255, 0, 0 });

    // https://datatracker.ietf.org/doc/html/rfc6386#section-9.1
    // The lowest bit of a frame's first byte is clear in a keyframe.
    auto is_keyframe_by_its_bytes = [](ReadonlyBytes data) { return (data[0] & 1) == 0; };

    Vector<bool> keyframes;
    for (int index = 0; index < 6; ++index) {
        auto const& picture = index % 2 == 0 ? rgb_picture : i420_picture;
        MUST(encoder->load_picture(picture.metadata, picture.buffer.bytes()));
        auto frame = MUST(encoder->encode_loaded_picture(AK::Duration::from_milliseconds(index * 33), index == 3));
        VERIFY(frame.has_value());
        EXPECT(!frame->data.is_empty());
        EXPECT_EQ(frame->is_keyframe, is_keyframe_by_its_bytes(frame->data));
        keyframes.append(frame->is_keyframe);
    }
    EXPECT_EQ(keyframes, (Vector<bool> { true, false, false, true, false, false }));

    auto larger_picture = i420_picture_of(128, 72, { 255, 0, 0 });
    EXPECT(encoder->load_picture(larger_picture.metadata, larger_picture.buffer.bytes()).is_error());
}

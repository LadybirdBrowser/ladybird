/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoEncoder.h>
#include <LibMediaCodecs/I420Conversion.h>
#include <LibMediaCodecs/VideoFramePool.h>
#include <LibTest/TestCase.h>

namespace {

// Rows of pixels that are all one color, in the order blue, green, red, alpha.
ByteBuffer pixels_of(int width, int height, Array<u8, 4> pixel)
{
    auto pixels = MUST(ByteBuffer::create_uninitialized(static_cast<size_t>(width) * height * 4));
    for (size_t i = 0; i < pixels.size(); ++i)
        pixels[i] = pixel[i % 4];
    return pixels;
}

// An I420 picture in shared memory, as the media server gives one to an encoder.
struct Picture {
    Media::VideoFrameMetadata metadata;
    Core::AnonymousBuffer buffer;
    Gfx::YUVData planes;
};

Picture picture_to_fill(int width, int height)
{
    Media::VideoFrameMetadata metadata;
    metadata.size = { width, height };
    metadata.bit_depth = 8;
    metadata.subsampling = Media::Subsampling::yuv420();
    metadata.color_metadata.cicp = Media::SRGB_AS_BT601_LIMITED_RANGE;
    auto layout = MUST(Media::frame_plane_layout(metadata.size, metadata.bit_depth, metadata.subsampling));
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(layout.total_byte_count));
    auto planes = MUST(Media::yuv_data_in_slot({ buffer.data<u8>(), buffer.size() }, metadata.size, metadata.bit_depth, metadata.subsampling, metadata.color_metadata.cicp));
    return { metadata, move(buffer), move(planes) };
}

Picture picture_of(int width, int height, Array<u8, 4> pixel)
{
    auto pixels = pixels_of(width, height, pixel);
    auto picture = picture_to_fill(width, height);
    MUST(Media::write_bgra_as_i420(pixels, static_cast<size_t>(width) * 4, picture.planes));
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
    auto white = picture_of(4, 4, { 255, 255, 255, 255 });
    expect_planes(white.planes, 235, 128, 128);
    auto black = picture_of(4, 4, { 0, 0, 0, 255 });
    expect_planes(black.planes, 16, 128, 128);
    auto red = picture_of(4, 4, { 0, 0, 255, 255 });
    expect_planes(red.planes, 82, 90, 240);
}

TEST_CASE(pictures_of_odd_size_round_their_chroma_up)
{
    auto picture = picture_of(5, 3, { 0, 0, 255, 255 });
    EXPECT_EQ(picture.planes.y_data().size(), 15u);
    EXPECT_EQ(picture.planes.u_data().size(), 6u);
    EXPECT_EQ(picture.planes.v_data().size(), 6u);
    expect_planes(picture.planes, 82, 90, 240);
}

TEST_CASE(pictures_need_all_their_pixels)
{
    auto pixels = pixels_of(4, 4, { 0, 0, 0, 255 });
    auto picture = picture_to_fill(4, 4);
    EXPECT(Media::write_bgra_as_i420(pixels.bytes().slice(0, 60), 16, picture.planes).is_error());
    EXPECT(Media::write_bgra_as_i420(pixels, 12, picture.planes).is_error());
}

TEST_CASE(vp8_frames_follow_from_a_keyframe_and_keyframes_come_when_asked_for)
{
    auto encoder = MUST(Media::FFmpeg::FFmpegVideoEncoder::try_create(Media::CodecID::VP8, 64, 36, 200'000));
    auto picture = picture_of(64, 36, { 0, 0, 255, 255 });

    // https://datatracker.ietf.org/doc/html/rfc6386#section-9.1
    // The lowest bit of a frame's first byte is clear in a keyframe.
    auto is_keyframe_by_its_bytes = [](ReadonlyBytes data) { return (data[0] & 1) == 0; };

    Vector<bool> keyframes;
    for (int index = 0; index < 6; ++index) {
        MUST(encoder->load_picture(picture.metadata, picture.buffer.bytes()));
        auto frame = MUST(encoder->encode_loaded_picture(AK::Duration::from_milliseconds(index * 33), index == 3));
        VERIFY(frame.has_value());
        EXPECT(!frame->data.is_empty());
        EXPECT_EQ(frame->is_keyframe, is_keyframe_by_its_bytes(frame->data));
        keyframes.append(frame->is_keyframe);
    }
    EXPECT_EQ(keyframes, (Vector<bool> { true, false, false, true, false, false }));

    auto larger_picture = picture_to_fill(128, 72);
    EXPECT(encoder->load_picture(larger_picture.metadata, larger_picture.buffer.bytes()).is_error());
}

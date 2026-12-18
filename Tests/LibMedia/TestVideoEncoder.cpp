/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVideoEncoder.h>
#include <LibMediaCodecs/I420Conversion.h>
#include <LibMediaCodecs/VideoFrame.h>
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

Media::VideoFrameToFill frame_to_fill(int width, int height)
{
    // NB: The pool stays for as long as the frame does.
    auto pool = MUST(Media::VideoFramePool::create());
    return MUST(Media::acquire_video_frame_to_fill(*pool, Media::i420_frame_metadata({ width, height }, Media::SRGB_AS_BT601_LIMITED_RANGE)));
}

Media::VideoFrameToFill frame_of(int width, int height, Array<u8, 4> pixel)
{
    auto pixels = pixels_of(width, height, pixel);
    auto frame = frame_to_fill(width, height);
    MUST(Media::write_bgra_as_i420(pixels, static_cast<size_t>(width) * 4, frame.planes));
    return frame;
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
    auto white = frame_of(4, 4, { 255, 255, 255, 255 });
    expect_planes(white.planes, 235, 128, 128);
    auto black = frame_of(4, 4, { 0, 0, 0, 255 });
    expect_planes(black.planes, 16, 128, 128);
    auto red = frame_of(4, 4, { 0, 0, 255, 255 });
    expect_planes(red.planes, 82, 90, 240);

    auto red_first_pixels = pixels_of(4, 4, { 255, 0, 0, 255 });
    auto red_first = frame_to_fill(4, 4);
    MUST(Media::write_rgba_as_i420(red_first_pixels, 16, red_first.planes));
    expect_planes(red_first.planes, 82, 90, 240);
}

TEST_CASE(pictures_of_odd_size_round_their_chroma_up)
{
    auto picture = frame_of(5, 3, { 0, 0, 255, 255 });
    EXPECT_EQ(picture.planes.y_data().size(), 15u);
    EXPECT_EQ(picture.planes.u_data().size(), 6u);
    EXPECT_EQ(picture.planes.v_data().size(), 6u);
    expect_planes(picture.planes, 82, 90, 240);
}

TEST_CASE(pictures_need_all_their_pixels)
{
    auto pixels = pixels_of(4, 4, { 0, 0, 0, 255 });
    auto picture = frame_to_fill(4, 4);
    EXPECT(Media::write_bgra_as_i420(pixels.bytes().slice(0, 60), 16, picture.planes).is_error());
    EXPECT(Media::write_bgra_as_i420(pixels, 12, picture.planes).is_error());

    auto pool = MUST(Media::VideoFramePool::create());
    EXPECT(Media::acquire_video_frame_to_fill(*pool, Media::i420_frame_metadata({ 0, 4 }, Media::SRGB_AS_BT601_LIMITED_RANGE)).is_error());
}

TEST_CASE(vp8_frames_follow_from_a_keyframe_and_keyframes_come_when_asked_for)
{
    auto encoder = MUST(Media::FFmpeg::FFmpegVideoEncoder::try_create(Media::CodecID::VP8, 64, 36, 200'000));
    auto picture = frame_of(64, 36, { 0, 0, 255, 255 });

    // https://datatracker.ietf.org/doc/html/rfc6386#section-9.1
    // The lowest bit of a frame's first byte is clear in a keyframe.
    auto is_keyframe_by_its_bytes = [](ReadonlyBytes data) { return (data[0] & 1) == 0; };

    Vector<bool> keyframes;
    for (int index = 0; index < 6; ++index) {
        MUST(encoder->load_picture(picture.frame));
        auto frame = MUST(encoder->encode_loaded_picture(AK::Duration::from_milliseconds(index * 33), index == 3));
        VERIFY(frame.has_value());
        EXPECT(!frame->data.is_empty());
        EXPECT_EQ(frame->is_keyframe, is_keyframe_by_its_bytes(frame->data));
        keyframes.append(frame->is_keyframe);
    }
    EXPECT_EQ(keyframes, (Vector<bool> { true, false, false, true, false, false }));

    auto larger_picture = frame_to_fill(128, 72);
    EXPECT(encoder->load_picture(larger_picture.frame).is_error());
}

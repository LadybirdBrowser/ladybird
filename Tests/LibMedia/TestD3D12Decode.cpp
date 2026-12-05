/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Direct3DContext.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.h>
#include <LibMediaCodecs/WindowsMediaFoundation/WindowsMediaFoundationVideoDecoder.h>

#include "HardwareDecodeTestHarness.h"

namespace {

bool create_process_device()
{
    if (Media::D3D12VideoDevice::the() != nullptr)
        return true;

    initialize_video_decoder_server_features(
        "d3d12_video,d3d12_video.media_foundation,d3d12_video.media_foundation.h264,d3d12_video.media_foundation.h265,"
        "d3d12_video.bundled_ffmpeg,d3d12_video.bundled_ffmpeg.vp9,d3d12_video.bundled_ffmpeg.av1"sv);

    // Decodes on the adapter that the Compositor paints on.
    auto context = Gfx::create_direct3d_context();
    if (context.is_error())
        return false;
    auto adapter_luid = context.value()->adapter_luid();
    if (auto result = Media::D3D12VideoDevice::create_for_process(Gfx::GpuDeviceIdentity::from_direct3d_adapter_luid(adapter_luid)); result.is_error()) {
        warnln("Could not create a Direct3D 12 device for decoding video: {}", result.error());
        return false;
    }
    return true;
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_d3d12va_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (!create_process_device())
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "No Direct3D 12 device can decode video"sv);
    return Media::FFmpeg::FFmpegD3D12VAVideoDecoder::try_create(codec_id, codec_initialization_data);
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_media_foundation_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (!create_process_device())
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "No Direct3D 12 device can decode video"sv);
    auto decoder = TRY(Media::WindowsMediaFoundation::WindowsMediaFoundationVideoDecoder::try_create(codec_id, codec_initialization_data));
    // A transform that cannot decode into textures decodes in software instead.
    if (decoder->name() != "Media Foundation (Direct3D 12)"sv)
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "Media Foundation cannot decode the stream into textures"sv);
    return NonnullOwnPtr<Media::VideoDecoder> { move(decoder) };
}

}

TEST_CASE(vp9_frames_are_shared)
{
    expect_every_frame_exported("D3D12VA"sv, "./vp9_in_webm.webm"sv, Media::CodecID::VP9, create_d3d12va_decoder, 8, DXGI_FORMAT_NV12);
}

TEST_CASE(av1_frames_are_shared)
{
    expect_every_frame_exported("D3D12VA"sv, "./av1_in_webm.webm"sv, Media::CodecID::AV1, create_d3d12va_decoder, 8, DXGI_FORMAT_NV12);
}

TEST_CASE(vp9_frames_of_odd_size_are_shared)
{
    expect_every_frame_exported("D3D12VA"sv, "./vp9_odd_size.webm"sv, Media::CodecID::VP9, create_d3d12va_decoder, 8, DXGI_FORMAT_NV12);
}

TEST_CASE(av1_frames_of_odd_size_are_shared)
{
    expect_every_frame_exported("D3D12VA"sv, "./av1_odd_size.webm"sv, Media::CodecID::AV1, create_d3d12va_decoder, 8, DXGI_FORMAT_NV12);
}

TEST_CASE(h264_frames_are_shared)
{
    expect_every_frame_exported("Media Foundation"sv, "./avc.mp4"sv, Media::CodecID::H264, create_media_foundation_decoder, 8, DXGI_FORMAT_NV12);
}

// The in-box H.264 decoder has a fixed number of textures, and stalls for good once every one of them is held.
TEST_CASE(h264_keeps_decoding_while_the_most_frames_the_budget_allows_are_held)
{
    auto decoding = open_hardware_decoding("Media Foundation"sv, "./avc.mp4"sv, Media::CodecID::H264, create_media_foundation_decoder);
    if (!decoding.has_value())
        return;

    Vector<NonnullRefPtr<Media::VideoFrame>> held_frames;
    size_t frame_count = 0;
    while (true) {
        auto frame_result = decoding->next_frame();
        if (frame_result.is_error() && frame_result.error().category() == Media::DecoderErrorCategory::TryAgain) {
            EXPECT_EQ(held_frames.size(), static_cast<size_t>(Media::VideoSurfaceBudget::MAX_HELD_SURFACE_COUNT));
            held_frames.remove(0);
            continue;
        }
        if (frame_result.is_error()) {
            EXPECT_EQ(frame_result.error().category(), Media::DecoderErrorCategory::EndOfStream);
            break;
        }
        held_frames.append(frame_result.release_value());
        frame_count++;
    }
    EXPECT_EQ(frame_count, sample_count_of("./avc.mp4"sv));
}

// Outputs beyond those that may wait stay in the transform, so the in-box decoder refuses the 16th input in a row that is
// given without any output being taken.
TEST_CASE(h264_input_given_while_the_most_outputs_wait_is_decoded_once_they_are_taken)
{
    auto decoding = open_hardware_decoding("Media Foundation"sv, "./avc.mp4"sv, Media::CodecID::H264, create_media_foundation_decoder);
    if (!decoding.has_value())
        return;

    for (size_t i = 0; i < 15; i++) {
        auto sample = MUST(decoding->demuxer->get_next_sample_for_track(decoding->track));
        MUST(decoding->decoder->receive_coded_data(sample, Media::DecodeIntent::Output));
        decoding->given_sample_count++;
    }

    Vector<HardwareDecodedFrame> frames;
    auto error = decoding->decode_all(frames);
    EXPECT_EQ(error.category(), Media::DecoderErrorCategory::EndOfStream);
    EXPECT_EQ(frames.size(), sample_count_of("./avc.mp4"sv));
}

TEST_CASE(h265_10_bit_frames_are_shared)
{
    expect_every_frame_exported("Media Foundation"sv, "./hevc_10bit.mp4"sv, Media::CodecID::H265, create_media_foundation_decoder, 10, DXGI_FORMAT_P010);
}

TEST_CASE(vp9_keyframe_size_change_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("D3D12VA"sv, "./vp9_resize.webm"sv, Media::CodecID::VP9, create_d3d12va_decoder, 2, { 320, 240 }, { 640, 480 });
}

TEST_CASE(h264_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("Media Foundation"sv, "./h264_keyframe_resize.mkv"sv, Media::CodecID::H264, create_media_foundation_decoder, 20, { 320, 240 }, { 160, 120 });
}

TEST_CASE(h265_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("Media Foundation"sv, "./h265_keyframe_resize.mkv"sv, Media::CodecID::H265, create_media_foundation_decoder, 20, { 320, 240 }, { 256, 160 });
}

TEST_CASE(vp9_inter_frame_size_change_needs_another_decoder)
{
    expect_an_inter_frame_size_change_to_need_another_decoder("D3D12VA"sv, create_d3d12va_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
TEST_CASE(av1_sequence_with_larger_frames_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("D3D12VA"sv, "./av1_sequence_size_increase.webm"sv, Media::CodecID::AV1, create_d3d12va_decoder, 12, { 320, 240 }, { 640, 480 });
}

TEST_CASE(frames_carry_the_high_dynamic_range_metadata_in_their_bitstream)
{
    expect_the_high_dynamic_range_metadata_in_the_bitstream("D3D12VA"sv, create_d3d12va_decoder);
}

// The HEVC decoder decodes small pictures in software, and handing those out as textures leaves the device removed, so a
// stream that shrinks to them is refused before the transform sees them. The device is still usable afterwards.
TEST_CASE(h265_stream_that_shrinks_below_the_texture_size_needs_another_decoder)
{
    auto decoding = open_hardware_decoding("Media Foundation"sv, "./hevc_shrink_below_texture_size.mkv"sv, Media::CodecID::H265, create_media_foundation_decoder);
    if (!decoding.has_value())
        return;

    Vector<HardwareDecodedFrame> frames;
    auto error = decoding->decode_all(frames);
    EXPECT_EQ(error.category(), Media::DecoderErrorCategory::NotImplemented);
    EXPECT(!frames.is_empty());
    for (auto const& frame : frames)
        EXPECT_EQ(frame.size, Gfx::Size<u32>(256, 256));

    expect_every_frame_exported("Media Foundation"sv, "./hevc_10bit.mp4"sv, Media::CodecID::H265, create_media_foundation_decoder, 10, DXGI_FORMAT_P010);
}

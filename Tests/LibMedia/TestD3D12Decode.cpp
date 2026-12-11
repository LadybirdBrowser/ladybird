/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Direct3DContext.h>
#include <LibGfx/GpuDeviceIdentity.h>
#include <LibMediaCodecs/Direct3D12/D3D12VideoDevice.h>
#include <LibMediaCodecs/FFmpeg/FFmpegD3D12VAVideoDecoder.h>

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

TEST_CASE(vp9_keyframe_size_change_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("D3D12VA"sv, "./vp9_resize.webm"sv, Media::CodecID::VP9, create_d3d12va_decoder, 2, { 320, 240 }, { 640, 480 });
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

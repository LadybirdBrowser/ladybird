/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/VulkanContext.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#include <LibMediaCodecs/VideoFrame.h>
#include <LibMediaCodecs/VideoSurface.h>
#include <LibMediaCodecs/Vulkan/VulkanVideoDevice.h>

#include "HardwareDecodeTestHarness.h"

namespace {

bool create_process_device()
{
    if (Media::VulkanVideoDevice::the() != nullptr)
        return true;

    initialize_video_decoder_server_features(
        "vulkan_video,vulkan_video.bundled_ffmpeg,vulkan_video.bundled_ffmpeg.direct_export,vulkan_video.bundled_ffmpeg.vp9,vulkan_video.bundled_ffmpeg.av1,"
        "vulkan_video.system_ffmpeg,vulkan_video.system_ffmpeg.direct_export,vulkan_video.system_ffmpeg.h264,vulkan_video.system_ffmpeg.h265"sv);
    Media::FFmpeg::SystemFFmpeg::load();

    return create_on_first_capable_vulkan_device(VK_API_VERSION_1_3, [](VkPhysicalDevice physical_device) {
        return !Media::VulkanVideoDevice::create_for_process(Gfx::gpu_device_identity_of(physical_device)).is_error();
    });
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_vulkan_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (!create_process_device())
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "No Vulkan device can decode video"sv);
    return Media::FFmpeg::FFmpegVulkanVideoDecoder::try_create(codec_id, codec_initialization_data);
}

}

TEST_CASE(vp9_keyframe_size_change_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("Vulkan"sv, "./vp9_resize.webm"sv, Media::CodecID::VP9, create_vulkan_decoder, 2, { 320, 240 }, { 640, 480 });
}

TEST_CASE(h264_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("Vulkan"sv, "./h264_keyframe_resize.mkv"sv, Media::CodecID::H264, create_vulkan_decoder, 20, { 320, 240 }, { 160, 120 });
}

TEST_CASE(h265_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("Vulkan"sv, "./h265_keyframe_resize.mkv"sv, Media::CodecID::H265, create_vulkan_decoder, 20, { 320, 240 }, { 256, 160 });
}

TEST_CASE(vp9_inter_frame_size_change_needs_another_decoder)
{
    expect_an_inter_frame_size_change_to_need_another_decoder("Vulkan"sv, create_vulkan_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
TEST_CASE(av1_sequence_with_larger_frames_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("Vulkan"sv, "./av1_sequence_size_increase.webm"sv, Media::CodecID::AV1, create_vulkan_decoder, 12, { 320, 240 }, { 640, 480 });
}

TEST_CASE(frames_carry_the_high_dynamic_range_metadata_in_their_bitstream)
{
    expect_the_high_dynamic_range_metadata_in_the_bitstream("Vulkan"sv, create_vulkan_decoder);
}

TEST_CASE(h265_frames_carry_their_own_hdr10_plus_scene_peaks)
{
    expect_scene_peaks_of_every_frame("Vulkan"sv, "./hevc_hdr10_plus_in_sei.mkv"sv, hevc_hdr10_plus_in_sei_scene_peaks, create_vulkan_decoder);
}

TEST_CASE(h265_frames_carry_their_own_dolby_vision_scene_peaks)
{
    expect_scene_peaks_of_every_frame("Vulkan"sv, "./hevc_dolby_vision_rpus.mkv"sv, hevc_dolby_vision_rpus_scene_peaks, create_vulkan_decoder);
}

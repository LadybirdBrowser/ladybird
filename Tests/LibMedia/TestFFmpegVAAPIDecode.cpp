/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/VulkanContext.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#include <LibMediaCodecs/VAAPI/VAAPIDisplay.h>
#include <libdrm/drm_fourcc.h>

#include "HardwareDecodeTestHarness.h"

namespace {

bool create_process_display()
{
    if (Media::VAAPIDisplay::the() != nullptr)
        return true;

    initialize_video_decoder_server_features(
        "vaapi_video,vaapi_video.bundled_ffmpeg,vaapi_video.bundled_ffmpeg.vp9,vaapi_video.bundled_ffmpeg.av1,"
        "vaapi_video.system_ffmpeg,vaapi_video.system_ffmpeg.h264,vaapi_video.system_ffmpeg.h265"sv);
    Media::FFmpeg::SystemFFmpeg::load();

    return create_on_first_capable_vulkan_device(VK_API_VERSION_1_1, [](VkPhysicalDevice physical_device) {
        auto render_node = Gfx::render_node_of(physical_device);
        return render_node.has_value() && !Media::VAAPIDisplay::create_for_process(render_node.value()).is_error();
    });
}

Media::DecoderErrorOr<NonnullOwnPtr<Media::VideoDecoder>> create_vaapi_decoder(Media::CodecID codec_id, ReadonlyBytes codec_initialization_data)
{
    if (!create_process_display())
        return Media::DecoderError::with_description(Media::DecoderErrorCategory::NotImplemented, "No VA-API display can decode video"sv);
    return Media::FFmpeg::FFmpegVAAPIVideoDecoder::try_create(codec_id, codec_initialization_data);
}

}

TEST_CASE(vp9_frames_are_exported)
{
    expect_every_frame_exported("VA-API"sv, "./vp9_in_webm.webm"sv, Media::CodecID::VP9, create_vaapi_decoder, 8, DRM_FORMAT_NV12);
}

TEST_CASE(av1_frames_are_exported)
{
    expect_every_frame_exported("VA-API"sv, "./av1_in_webm.webm"sv, Media::CodecID::AV1, create_vaapi_decoder, 8, DRM_FORMAT_NV12);
}

TEST_CASE(h264_frames_are_exported)
{
    expect_every_frame_exported("VA-API"sv, "./avc.mp4"sv, Media::CodecID::H264, create_vaapi_decoder, 8, DRM_FORMAT_NV12);
}

TEST_CASE(h265_10_bit_frames_are_exported)
{
    expect_every_frame_exported("VA-API"sv, "./hevc_10bit.mp4"sv, Media::CodecID::H265, create_vaapi_decoder, 10, DRM_FORMAT_P010);
}

TEST_CASE(vp9_keyframe_size_change_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("VA-API"sv, "./vp9_resize.webm"sv, Media::CodecID::VP9, create_vaapi_decoder, 2, { 320, 240 }, { 640, 480 });
}

TEST_CASE(h264_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("VA-API"sv, "./h264_keyframe_resize.mkv"sv, Media::CodecID::H264, create_vaapi_decoder, 20, { 320, 240 }, { 160, 120 });
}

TEST_CASE(h265_size_change_keeps_reordered_frames)
{
    expect_every_frame_across_a_size_change("VA-API"sv, "./h265_keyframe_resize.mkv"sv, Media::CodecID::H265, create_vaapi_decoder, 20, { 320, 240 }, { 256, 160 });
}

TEST_CASE(vp9_inter_frame_size_change_needs_another_decoder)
{
    expect_an_inter_frame_size_change_to_need_another_decoder("VA-API"sv, create_vaapi_decoder);
}

// A quality switch can start a sequence with larger frames, which FFmpeg does not renegotiate while the pixel format stays
// the same.
TEST_CASE(av1_sequence_with_larger_frames_continues_in_a_new_codec_context)
{
    expect_every_frame_across_a_size_change("VA-API"sv, "./av1_sequence_size_increase.webm"sv, Media::CodecID::AV1, create_vaapi_decoder, 12, { 320, 240 }, { 640, 480 });
}

TEST_CASE(frames_carry_the_high_dynamic_range_metadata_in_their_bitstream)
{
    expect_the_high_dynamic_range_metadata_in_the_bitstream("VA-API"sv, create_vaapi_decoder);
}

TEST_CASE(h265_frames_carry_their_own_hdr10_plus_scene_peaks)
{
    expect_scene_peaks_of_every_frame("VA-API"sv, "./hevc_hdr10_plus_in_sei.mkv"sv, hevc_hdr10_plus_in_sei_scene_peaks, create_vaapi_decoder);
}

TEST_CASE(h265_frames_carry_their_own_dolby_vision_scene_peaks)
{
    expect_scene_peaks_of_every_frame("VA-API"sv, "./hevc_dolby_vision_rpus.mkv"sv, hevc_dolby_vision_rpus_scene_peaks, create_vaapi_decoder);
}

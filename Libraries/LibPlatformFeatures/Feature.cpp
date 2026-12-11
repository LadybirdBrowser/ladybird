/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibPlatformFeatures/Feature.h>

namespace PlatformFeatures {

StringView feature_id(Feature feature)
{
    switch (feature) {
    case Feature::GpuPainting:
        return "gpu_painting"sv;
    case Feature::YCbCrImport:
        return "ycbcr_import"sv;
    case Feature::WgpuPainting:
        return "wgpu_painting"sv;
    case Feature::VulkanVideo:
        return "vulkan_video"sv;
    case Feature::VulkanVideoBundledFFmpeg:
        return "vulkan_video.bundled_ffmpeg"sv;
    case Feature::VulkanVideoBundledFFmpegDirectExport:
        return "vulkan_video.bundled_ffmpeg.direct_export"sv;
    case Feature::VulkanVideoBundledFFmpegVP9:
        return "vulkan_video.bundled_ffmpeg.vp9"sv;
    case Feature::VulkanVideoBundledFFmpegAV1:
        return "vulkan_video.bundled_ffmpeg.av1"sv;
    case Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag:
        return "vulkan_video.bundled_ffmpeg.av1.keep_sequence_header_enable_ref_mvs_flag"sv;
    case Feature::VulkanVideoSystemFFmpeg:
        return "vulkan_video.system_ffmpeg"sv;
    case Feature::VulkanVideoSystemFFmpegDirectExport:
        return "vulkan_video.system_ffmpeg.direct_export"sv;
    case Feature::VulkanVideoSystemFFmpegH264:
        return "vulkan_video.system_ffmpeg.h264"sv;
    case Feature::VulkanVideoSystemFFmpegH265:
        return "vulkan_video.system_ffmpeg.h265"sv;
    case Feature::VAAPIVideo:
        return "vaapi_video"sv;
    case Feature::VAAPIVideoBundledFFmpeg:
        return "vaapi_video.bundled_ffmpeg"sv;
    case Feature::VAAPIVideoBundledFFmpegVP9:
        return "vaapi_video.bundled_ffmpeg.vp9"sv;
    case Feature::VAAPIVideoBundledFFmpegAV1:
        return "vaapi_video.bundled_ffmpeg.av1"sv;
    case Feature::VAAPIVideoSystemFFmpeg:
        return "vaapi_video.system_ffmpeg"sv;
    case Feature::VAAPIVideoSystemFFmpegH264:
        return "vaapi_video.system_ffmpeg.h264"sv;
    case Feature::VAAPIVideoSystemFFmpegH265:
        return "vaapi_video.system_ffmpeg.h265"sv;
    case Feature::Direct3DVideoImport:
        return "direct3d_video_import"sv;
    case Feature::D3D12Video:
        return "d3d12_video"sv;
    case Feature::D3D12VideoMediaFoundation:
        return "d3d12_video.media_foundation"sv;
    case Feature::D3D12VideoMediaFoundationH264:
        return "d3d12_video.media_foundation.h264"sv;
    case Feature::D3D12VideoMediaFoundationH265:
        return "d3d12_video.media_foundation.h265"sv;
    case Feature::D3D12VideoBundledFFmpeg:
        return "d3d12_video.bundled_ffmpeg"sv;
    case Feature::D3D12VideoBundledFFmpegVP9:
        return "d3d12_video.bundled_ffmpeg.vp9"sv;
    case Feature::D3D12VideoBundledFFmpegAV1:
        return "d3d12_video.bundled_ffmpeg.av1"sv;
    case Feature::SystemFFmpegH265AlphaLayers:
        return "system_ffmpeg.h265_alpha_layers"sv;
    }
    VERIFY_NOT_REACHED();
}

Optional<Feature> feature_from_id(StringView id)
{
    for (auto feature : all_features) {
        if (feature_id(feature) == id)
            return feature;
    }
    return {};
}

FeatureProcess process_of(Feature feature)
{
    switch (feature) {
    case Feature::GpuPainting:
    case Feature::YCbCrImport:
    case Feature::WgpuPainting:
    case Feature::Direct3DVideoImport:
        return FeatureProcess::Compositor;
    case Feature::VulkanVideo:
    case Feature::VulkanVideoBundledFFmpeg:
    case Feature::VulkanVideoBundledFFmpegDirectExport:
    case Feature::VulkanVideoBundledFFmpegVP9:
    case Feature::VulkanVideoBundledFFmpegAV1:
    case Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag:
    case Feature::VulkanVideoSystemFFmpeg:
    case Feature::VulkanVideoSystemFFmpegDirectExport:
    case Feature::VulkanVideoSystemFFmpegH264:
    case Feature::VulkanVideoSystemFFmpegH265:
    case Feature::VAAPIVideo:
    case Feature::VAAPIVideoBundledFFmpeg:
    case Feature::VAAPIVideoBundledFFmpegVP9:
    case Feature::VAAPIVideoBundledFFmpegAV1:
    case Feature::VAAPIVideoSystemFFmpeg:
    case Feature::VAAPIVideoSystemFFmpegH264:
    case Feature::VAAPIVideoSystemFFmpegH265:
    case Feature::D3D12Video:
    case Feature::D3D12VideoMediaFoundation:
    case Feature::D3D12VideoMediaFoundationH264:
    case Feature::D3D12VideoMediaFoundationH265:
    case Feature::D3D12VideoBundledFFmpeg:
    case Feature::D3D12VideoBundledFFmpegVP9:
    case Feature::D3D12VideoBundledFFmpegAV1:
        return FeatureProcess::VideoDecoderServer;
    case Feature::SystemFFmpegH265AlphaLayers:
        return FeatureProcess::MediaServer;
    }
    VERIFY_NOT_REACHED();
}

Optional<Feature> dependency_of(Feature feature)
{
    switch (feature) {
    case Feature::GpuPainting:
    case Feature::WgpuPainting:
        return {};
    case Feature::YCbCrImport:
        return Feature::GpuPainting;
    case Feature::VulkanVideo:
        return Feature::YCbCrImport;
    case Feature::VulkanVideoBundledFFmpeg:
    case Feature::VulkanVideoSystemFFmpeg:
        return Feature::VulkanVideo;
    case Feature::VulkanVideoBundledFFmpegDirectExport:
    case Feature::VulkanVideoBundledFFmpegVP9:
    case Feature::VulkanVideoBundledFFmpegAV1:
        return Feature::VulkanVideoBundledFFmpeg;
    case Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag:
        return Feature::VulkanVideoBundledFFmpegAV1;
    case Feature::VulkanVideoSystemFFmpegDirectExport:
    case Feature::VulkanVideoSystemFFmpegH264:
    case Feature::VulkanVideoSystemFFmpegH265:
        return Feature::VulkanVideoSystemFFmpeg;
    case Feature::VAAPIVideo:
        return Feature::YCbCrImport;
    case Feature::VAAPIVideoBundledFFmpeg:
    case Feature::VAAPIVideoSystemFFmpeg:
        return Feature::VAAPIVideo;
    case Feature::VAAPIVideoBundledFFmpegVP9:
    case Feature::VAAPIVideoBundledFFmpegAV1:
        return Feature::VAAPIVideoBundledFFmpeg;
    case Feature::VAAPIVideoSystemFFmpegH264:
    case Feature::VAAPIVideoSystemFFmpegH265:
        return Feature::VAAPIVideoSystemFFmpeg;
    case Feature::Direct3DVideoImport:
        return Feature::GpuPainting;
    case Feature::D3D12Video:
        return Feature::Direct3DVideoImport;
    case Feature::D3D12VideoMediaFoundation:
    case Feature::D3D12VideoBundledFFmpeg:
        return Feature::D3D12Video;
    case Feature::D3D12VideoMediaFoundationH264:
    case Feature::D3D12VideoMediaFoundationH265:
        return Feature::D3D12VideoMediaFoundation;
    case Feature::D3D12VideoBundledFFmpegVP9:
    case Feature::D3D12VideoBundledFFmpegAV1:
        return Feature::D3D12VideoBundledFFmpeg;
    case Feature::SystemFFmpegH265AlphaLayers:
        return {};
    }
    VERIFY_NOT_REACHED();
}

bool is_on_by_default(Feature feature)
{
    // The renderer that paints through wgpu is still being written.
    return feature != Feature::WgpuPainting;
}

StringView process_name(FeatureProcess process)
{
    switch (process) {
    case FeatureProcess::Compositor:
        return "ladybird-gpu"sv;
    case FeatureProcess::VideoDecoderServer:
        return "ladybird-video"sv;
    case FeatureProcess::MediaServer:
        return "ladybird-media"sv;
    }
    VERIFY_NOT_REACHED();
}

}

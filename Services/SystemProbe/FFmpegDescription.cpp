/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibMediaCodecs/FFmpeg/BundledFFmpeg.h>
#include <LibMediaCodecs/FFmpeg/FFmpegFunctions.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVAAPIVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/FFmpegVulkanVideoDecoder.h>
#include <LibMediaCodecs/FFmpeg/SystemFFmpeg.h>
#include <LibPlatformFeatures/Build.h>
#include <SystemProbe/FFmpegDescription.h>

static PlatformFeatures::FFmpegFacts describe_ffmpeg(Media::FFmpeg::FFmpegFunctions const& functions)
{
    return {
        .avcodec_version = functions.avcodec_version(),
        .avutil_version = functions.avutil_version(),
    };
}

Optional<PlatformFeatures::FFmpegFacts> describe_bundled_ffmpeg()
{
    if (auto result = Media::FFmpeg::load_bundled_ffmpeg(); result.is_error()) {
        warnln("Could not load the bundled FFmpeg: {}", result.error());
        return {};
    }
    auto facts = describe_ffmpeg(Media::FFmpeg::FFmpegFunctions::bundled());
    facts.has_vulkan_decoder_for_its_version = true;
    facts.has_vaapi_decoder_for_its_version = true;
    return facts;
}

Optional<PlatformFeatures::FFmpegFacts> describe_system_ffmpeg()
{
    if constexpr (PlatformFeatures::this_build.has_system_ffmpeg) {
        Media::FFmpeg::SystemFFmpeg::load();
        if (auto const* system_ffmpeg = Media::FFmpeg::SystemFFmpeg::the()) {
            auto facts = describe_ffmpeg(system_ffmpeg->functions());
#ifdef USE_VULKAN_DMABUF_IMAGES
            facts.has_vulkan_decoder_for_its_version = Media::FFmpeg::FFmpegVulkanVideoDecoder::has_vulkan_decoder_for_system_ffmpeg();
#endif
#ifdef USE_VAAPI
            facts.has_vaapi_decoder_for_its_version = Media::FFmpeg::FFmpegVAAPIVideoDecoder::has_vaapi_decoder_for_system_ffmpeg();
#endif
            return facts;
        }
    }
    return {};
}

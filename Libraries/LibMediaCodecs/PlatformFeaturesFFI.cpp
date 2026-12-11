/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Mutex.h>
#include <AK/NeverDestroyed.h>
#include <AK/StdLibExtras.h>
#include <LibMediaCodecs/PlatformFeaturesFFI.h>
#include <LibPlatformFeatures/ProcessFeatures.h>

using PlatformFeatures::Feature;

static_assert(sizeof(Feature) == 1);
static_assert(to_underlying(Feature::GpuPainting) == 0);
static_assert(to_underlying(Feature::YCbCrImport) == 1);
static_assert(to_underlying(Feature::VulkanVideo) == 2);
static_assert(to_underlying(Feature::VulkanVideoBundledFFmpeg) == 3);
static_assert(to_underlying(Feature::VulkanVideoBundledFFmpegDirectExport) == 4);
static_assert(to_underlying(Feature::VulkanVideoBundledFFmpegVP9) == 5);
static_assert(to_underlying(Feature::VulkanVideoBundledFFmpegAV1) == 6);
static_assert(to_underlying(Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag) == 7);
static_assert(to_underlying(Feature::VulkanVideoSystemFFmpeg) == 8);
static_assert(to_underlying(Feature::VulkanVideoSystemFFmpegDirectExport) == 9);
static_assert(to_underlying(Feature::VulkanVideoSystemFFmpegH264) == 10);
static_assert(to_underlying(Feature::VulkanVideoSystemFFmpegH265) == 11);
static_assert(to_underlying(Feature::VAAPIVideo) == 12);
static_assert(to_underlying(Feature::VAAPIVideoBundledFFmpeg) == 13);
static_assert(to_underlying(Feature::VAAPIVideoBundledFFmpegVP9) == 14);
static_assert(to_underlying(Feature::VAAPIVideoBundledFFmpegAV1) == 15);
static_assert(to_underlying(Feature::VAAPIVideoSystemFFmpeg) == 16);
static_assert(to_underlying(Feature::VAAPIVideoSystemFFmpegH264) == 17);
static_assert(to_underlying(Feature::VAAPIVideoSystemFFmpegH265) == 18);
static_assert(to_underlying(Feature::Direct3DVideoImport) == 19);
static_assert(to_underlying(Feature::D3D12Video) == 20);
static_assert(to_underlying(Feature::D3D12VideoMediaFoundation) == 21);
static_assert(to_underlying(Feature::D3D12VideoMediaFoundationH264) == 22);
static_assert(to_underlying(Feature::D3D12VideoMediaFoundationH265) == 23);
static_assert(to_underlying(Feature::D3D12VideoBundledFFmpeg) == 24);
static_assert(to_underlying(Feature::D3D12VideoBundledFFmpegVP9) == 25);
static_assert(to_underlying(Feature::D3D12VideoBundledFFmpegAV1) == 26);
static_assert(to_underlying(Feature::SystemFFmpegH265AlphaLayers) == 27);
static_assert(to_underlying(Feature::WgpuPainting) == 28);
static_assert(PlatformFeatures::all_features.size() == 29);

bool ladybird_media_process_feature_is_enabled(Feature feature)
{
    return PlatformFeatures::ProcessFeatures::the().is_enabled(feature);
}

void ladybird_media_initialize_video_decoder_server_features_for_testing(LadybirdMediaBytes features)
{
    static NeverDestroyed<Mutex> mutex;
    static bool is_initialized = false;
    MutexLocker locker { *mutex };
    if (is_initialized)
        return;
    StringView features_text { features.data, features.size };
    PlatformFeatures::ProcessFeatures::initialize_for_current_process(MUST(PlatformFeatures::ProcessFeatures::from_string(PlatformFeatures::FeatureProcess::VideoDecoderServer, features_text)));
    is_initialized = true;
}

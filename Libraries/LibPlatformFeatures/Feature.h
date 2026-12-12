/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/StringView.h>

namespace PlatformFeatures {

// The process that uses a feature, and the only one told whether it is enabled.
enum class FeatureProcess : u8 {
    Compositor,
    VideoDecoderServer,
    MediaServer,
};

// A feature is only enabled while the feature it depends on is, so each one is declared after its dependency.
enum class Feature : u8 {
    GpuPainting,
    YCbCrImport,
    WgpuPainting,
    VulkanVideo,
    VulkanVideoBundledFFmpeg,
    VulkanVideoBundledFFmpegDirectExport,
    VulkanVideoBundledFFmpegVP9,
    VulkanVideoBundledFFmpegAV1,
    VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag,
    VulkanVideoSystemFFmpeg,
    VulkanVideoSystemFFmpegDirectExport,
    VulkanVideoSystemFFmpegH264,
    VulkanVideoSystemFFmpegH265,
    VAAPIVideo,
    VAAPIVideoBundledFFmpeg,
    VAAPIVideoBundledFFmpegVP9,
    VAAPIVideoBundledFFmpegAV1,
    VAAPIVideoSystemFFmpeg,
    VAAPIVideoSystemFFmpegH264,
    VAAPIVideoSystemFFmpegH265,
    Direct3DVideoImport,
    D3D12Video,
    D3D12VideoMediaFoundation,
    D3D12VideoMediaFoundationH264,
    D3D12VideoMediaFoundationH265,
    D3D12VideoBundledFFmpeg,
    D3D12VideoBundledFFmpegVP9,
    D3D12VideoBundledFFmpegAV1,
    SystemFFmpegH265AlphaLayers,
};

constexpr Array all_features {
    Feature::GpuPainting,
    Feature::YCbCrImport,
    Feature::WgpuPainting,
    Feature::VulkanVideo,
    Feature::VulkanVideoBundledFFmpeg,
    Feature::VulkanVideoBundledFFmpegDirectExport,
    Feature::VulkanVideoBundledFFmpegVP9,
    Feature::VulkanVideoBundledFFmpegAV1,
    Feature::VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag,
    Feature::VulkanVideoSystemFFmpeg,
    Feature::VulkanVideoSystemFFmpegDirectExport,
    Feature::VulkanVideoSystemFFmpegH264,
    Feature::VulkanVideoSystemFFmpegH265,
    Feature::VAAPIVideo,
    Feature::VAAPIVideoBundledFFmpeg,
    Feature::VAAPIVideoBundledFFmpegVP9,
    Feature::VAAPIVideoBundledFFmpegAV1,
    Feature::VAAPIVideoSystemFFmpeg,
    Feature::VAAPIVideoSystemFFmpegH264,
    Feature::VAAPIVideoSystemFFmpegH265,
    Feature::Direct3DVideoImport,
    Feature::D3D12Video,
    Feature::D3D12VideoMediaFoundation,
    Feature::D3D12VideoMediaFoundationH264,
    Feature::D3D12VideoMediaFoundationH265,
    Feature::D3D12VideoBundledFFmpeg,
    Feature::D3D12VideoBundledFFmpegVP9,
    Feature::D3D12VideoBundledFFmpegAV1,
    Feature::SystemFFmpegH265AlphaLayers,
};

StringView feature_id(Feature);
Optional<Feature> feature_from_id(StringView);
FeatureProcess process_of(Feature);
Optional<Feature> dependency_of(Feature);
// A feature that is off by default is only enabled when the user turns it on.
bool is_on_by_default(Feature);

StringView process_name(FeatureProcess);

}

template<>
struct AK::Formatter<PlatformFeatures::Feature> : Formatter<StringView> {
    ErrorOr<void> format(FormatBuilder& builder, PlatformFeatures::Feature feature)
    {
        return Formatter<StringView>::format(builder, PlatformFeatures::feature_id(feature));
    }
};

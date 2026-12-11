/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The values of PlatformFeatures::Feature in Libraries/LibPlatformFeatures/Feature.h, which
// Libraries/LibMediaCodecs/PlatformFeaturesFFI.cpp asserts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PlatformFeature {
    GpuPainting = 0,
    YCbCrImport = 1,
    VulkanVideo = 2,
    VulkanVideoBundledFFmpeg = 3,
    VulkanVideoBundledFFmpegDirectExport = 4,
    VulkanVideoBundledFFmpegVP9 = 5,
    VulkanVideoBundledFFmpegAV1 = 6,
    VulkanVideoBundledFFmpegAV1KeepSequenceHeaderEnableRefMVsFlag = 7,
    VulkanVideoSystemFFmpeg = 8,
    VulkanVideoSystemFFmpegDirectExport = 9,
    VulkanVideoSystemFFmpegH264 = 10,
    VulkanVideoSystemFFmpegH265 = 11,
    VAAPIVideo = 12,
    VAAPIVideoBundledFFmpeg = 13,
    VAAPIVideoBundledFFmpegVP9 = 14,
    VAAPIVideoBundledFFmpegAV1 = 15,
    VAAPIVideoSystemFFmpeg = 16,
    VAAPIVideoSystemFFmpegH264 = 17,
    VAAPIVideoSystemFFmpegH265 = 18,
    Direct3DVideoImport = 19,
    D3D12Video = 20,
    D3D12VideoMediaFoundation = 21,
    D3D12VideoMediaFoundationH264 = 22,
    D3D12VideoMediaFoundationH265 = 23,
    D3D12VideoBundledFFmpeg = 24,
    D3D12VideoBundledFFmpegVP9 = 25,
    D3D12VideoBundledFFmpegAV1 = 26,
    SystemFFmpegH265AlphaLayers = 27,
    WgpuPainting = 28,
}

// Libraries/LibMediaCodecs/PlatformFeaturesFFI.h declares the same functions.
unsafe extern "C" {
    fn ladybird_media_process_feature_is_enabled(feature: PlatformFeature) -> bool;
    #[cfg(test)]
    fn ladybird_media_initialize_video_decoder_server_features_for_testing(features: ak::Span<'_, u8>);
}

// Only for a process whose features are set up.
pub fn process_feature_is_enabled(feature: PlatformFeature) -> bool {
    // SAFETY: The function only reads the process's features.
    unsafe { ladybird_media_process_feature_is_enabled(feature) }
}

// Sets up the process's features once, as a VideoDecoderServer with nothing blocked would. The features are named as
// in their text form.
#[cfg(test)]
pub fn initialize_video_decoder_server_features(features: &str) {
    // SAFETY: The function only reads the features during the call.
    unsafe { ladybird_media_initialize_video_decoder_server_features_for_testing(ak::Span::new(features.as_bytes())) };
}

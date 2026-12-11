/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_hardware_decoder_shim::{
    FFmpegHardwareAcceleration, FFmpegHardwareDecoderBackend, FFmpegHardwareLibrary,
};
use crate::ffmpeg::ffmpeg_hardware_video_decoder::{FFmpegHardwareVideoDecoder, video_surface_from_dma_buf};
use crate::platform_features::{PlatformFeature, process_feature_is_enabled};
use crate::vulkan::vulkan_video_device::{ChecksExportableFormat, VulkanVideoDevice};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parse_configuration_record};
use libmedia_rust::codecs::{h264, h265};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder::VideoDecoder;

fn backend_for(codec_id: CodecID) -> Option<FFmpegHardwareDecoderBackend> {
    match codec_id {
        CodecID::VP9 | CodecID::AV1 => FFmpegHardwareDecoderBackend::for_library(
            FFmpegHardwareAcceleration::Vulkan,
            FFmpegHardwareLibrary::Bundled,
        ),
        CodecID::H264 | CodecID::H265 => {
            FFmpegHardwareDecoderBackend::for_library(FFmpegHardwareAcceleration::Vulkan, FFmpegHardwareLibrary::System)
        }
        _ => None,
    }
}

// Each codec's feature depends on the feature of the FFmpeg that decodes it.
fn may_decode(codec_id: CodecID) -> bool {
    let feature = match codec_id {
        CodecID::VP9 => Some(PlatformFeature::VulkanVideoBundledFFmpegVP9),
        CodecID::AV1 => Some(PlatformFeature::VulkanVideoBundledFFmpegAV1),
        CodecID::H264 => Some(PlatformFeature::VulkanVideoSystemFFmpegH264),
        CodecID::H265 => Some(PlatformFeature::VulkanVideoSystemFFmpegH265),
        _ => None,
    };
    feature.is_some_and(process_feature_is_enabled)
}

struct VulkanVideoProfile {
    // As the codec's bitstream numbers it.
    profile: u8,
    bit_depth: u8,
}

fn profile_for(codec: &ParsedCodec) -> Option<VulkanVideoProfile> {
    // Only 4:2:0 profiles decode to the formats that export.
    let mut bit_depth = 8;
    let profile = match codec.codec_id() {
        CodecID::VP9 => {
            let mut profile = 0;
            if let Some(parameters) = codec.vp9_parameters() {
                profile = parameters.profile;
                bit_depth = parameters.bit_depth.max(8);
            }
            if profile != 0 && profile != 2 {
                return None;
            }
            profile
        }
        CodecID::AV1 => {
            let mut profile = 0;
            if let Some(parameters) = codec.av1_parameters() {
                profile = parameters.profile;
                bit_depth = parameters.bit_depth.max(8);
            }
            if profile != 0 {
                return None;
            }
            profile
        }
        CodecID::H264 => {
            // Without a profile, ask for High, which can decode the other two.
            let mut profile_idc = 100;
            if let Some(parameters) = codec.h264_parameters() {
                match parameters.profile().unwrap_or(h264::Profile::High10) {
                    h264::Profile::Baseline => profile_idc = 66,
                    h264::Profile::Main => profile_idc = 77,
                    h264::Profile::High => {}
                    _ => return None,
                }
            }
            profile_idc
        }
        CodecID::H265 => {
            let mut profile_idc = 1;
            if let Some(parameters) = codec.h265_parameters() {
                match parameters.profile().unwrap_or(h265::Profile::Main12) {
                    h265::Profile::Main => {}
                    h265::Profile::Main10 => {
                        profile_idc = 2;
                        bit_depth = 10;
                    }
                    _ => return None,
                }
            }
            profile_idc
        }
        _ => unreachable!(),
    };

    // Only 8 and 10 bit samples decode into the formats that export.
    if bit_depth != 8 && bit_depth != 10 {
        return None;
    }
    Some(VulkanVideoProfile { profile, bit_depth })
}

fn capabilities_with_backend(
    backend: FFmpegHardwareDecoderBackend,
    codec: &ParsedCodec,
    checks_exportable_format: ChecksExportableFormat,
) -> Option<DecoderCapabilities> {
    let device = VulkanVideoDevice::the()?;

    let codec_id = codec.codec_id();
    if !backend.has_decoder(codec_id) {
        return None;
    }
    let profile = profile_for(codec)?;
    if !device.decodes(
        codec_id,
        profile.profile,
        profile.bit_depth,
        backend.library_version(),
        checks_exportable_format,
    ) {
        return None;
    }

    Some(DecoderCapabilities {
        smooth: true,
        power_efficient: true,
    })
}

fn try_create_with_backend(
    backend: FFmpegHardwareDecoderBackend,
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    if VulkanVideoDevice::the().is_none() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No Vulkan device can decode video in this process",
        ));
    }
    // The checks that depend on the stream's profile use the one its configuration names, if it has one.
    let codec = parse_configuration_record(codec_id, codec_initialization_data).unwrap_or(ParsedCodec::new(codec_id));
    if capabilities_with_backend(backend, &codec, ChecksExportableFormat::No).is_none() {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("The Vulkan device cannot decode codec {codec_id} with this FFmpeg"),
        ));
    }

    Ok(Box::new(FFmpegHardwareVideoDecoder::try_create(
        backend,
        "Vulkan",
        "VulkanDecode",
        video_surface_from_dma_buf,
        codec_id,
        codec_initialization_data,
    )?))
}

// Decodes through FFmpeg's Vulkan hardware acceleration: VP9 and AV1 with the bundled FFmpeg, and H.264 and HEVC,
// which we ship no decoders for, with the system's.
pub struct FFmpegVulkanVideoDecoder;

impl FFmpegVulkanVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        // A process with no device has not necessarily set its features up either.
        VulkanVideoDevice::the()?;
        let codec_id = codec.codec_id();
        if !may_decode(codec_id) {
            return None;
        }
        let backend = backend_for(codec_id)?;
        capabilities_with_backend(backend, codec, ChecksExportableFormat::Yes)
    }

    pub fn try_create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        if VulkanVideoDevice::the().is_none() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No Vulkan device can decode video in this process",
            ));
        }
        let backend = if may_decode(codec_id) {
            backend_for(codec_id)
        } else {
            None
        };
        let Some(backend) = backend else {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("No FFmpeg can decode codec {codec_id} through Vulkan"),
            ));
        };
        try_create_with_backend(backend, codec_id, codec_initialization_data)
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;

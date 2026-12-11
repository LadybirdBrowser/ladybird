/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::direct3d12::d3d12_video_device::D3D12VideoDevice;
use crate::ffmpeg::ffmpeg_hardware_decoder_shim::{
    FFmpegHardwareAcceleration, FFmpegHardwareDecoderBackend, FFmpegHardwareLibrary, FFmpegHardwareSurface,
};
use crate::ffmpeg::ffmpeg_hardware_video_decoder::FFmpegHardwareVideoDecoder;
use crate::platform_features::{PlatformFeature, process_feature_is_enabled};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parse_configuration_record};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder::VideoDecoder;
use libmedia_rust::video_surface::VideoSurface;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

fn may_decode(codec_id: CodecID) -> bool {
    match codec_id {
        CodecID::VP9 => process_feature_is_enabled(PlatformFeature::D3D12VideoBundledFFmpegVP9),
        CodecID::AV1 => process_feature_is_enabled(PlatformFeature::D3D12VideoBundledFFmpegAV1),
        _ => false,
    }
}

fn backend() -> Option<FFmpegHardwareDecoderBackend> {
    FFmpegHardwareDecoderBackend::for_library(FFmpegHardwareAcceleration::D3D12VA, FFmpegHardwareLibrary::Bundled)
}

fn share_texture(surface: FFmpegHardwareSurface) -> DecoderErrorOr<Arc<VideoSurface>> {
    let FFmpegHardwareSurface::Direct3D12Texture(texture) = surface;
    let Some(device) = D3D12VideoDevice::the() else {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "Could not share a decoded texture: The process has no Direct3D 12 device",
        ));
    };
    // SAFETY: The texture lives as long as the frame it was exported from, which is held during this call.
    let texture = unsafe { ID3D12Resource::from_raw_borrowed(&texture) }.unwrap();
    match device.share_texture(texture) {
        Ok(surface) => Ok(Arc::new(surface)),
        Err(error) => Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("Could not share a decoded texture: {error}"),
        )),
    }
}

// Decodes VP9 and AV1 through the bundled FFmpeg's D3D12VA hardware acceleration, into textures that another process
// samples.
pub struct FFmpegD3D12VAVideoDecoder;

impl FFmpegD3D12VAVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        // A process with no device has not necessarily set its features up either.
        let device = D3D12VideoDevice::the()?;
        if !may_decode(codec.codec_id()) {
            return None;
        }
        if !backend().is_some_and(|backend| backend.has_decoder(codec.codec_id())) {
            return None;
        }
        device.end_process_if_removed();
        if !device.decodes(codec) {
            return None;
        }
        Some(DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        })
    }

    pub fn try_create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        // The checks that depend on the stream's profile use the one its configuration names, if it has one.
        let codec =
            parse_configuration_record(codec_id, codec_initialization_data).unwrap_or(ParsedCodec::new(codec_id));
        let backend = backend().filter(|_| Self::capabilities(&codec).is_some());
        let Some(backend) = backend else {
            return Err(DecoderError::format(
                DecoderErrorCategory::NotImplemented,
                format_args!("The GPU cannot decode codec {codec_id} through D3D12VA"),
            ));
        };
        Ok(Box::new(FFmpegHardwareVideoDecoder::try_create(
            backend,
            "D3D12VA",
            "D3D12VADecode",
            share_texture,
            codec_id,
            codec_initialization_data,
        )?))
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;

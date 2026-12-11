/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_hardware_decoder_shim::{
    FFmpegHardwareAcceleration, FFmpegHardwareDecoderBackend, FFmpegHardwareLibrary, FFmpegHardwareSurface,
};
use crate::ffmpeg::ffmpeg_hardware_video_decoder::FFmpegHardwareVideoDecoder;
use crate::platform_features::{PlatformFeature, process_feature_is_enabled};
use crate::vaapi::vaapi_display::VAAPIDisplay;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parse_configuration_record};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder::VideoDecoder;
use libmedia_rust::video_surface::VideoSurface;
use std::sync::Arc;

fn backend_for(codec_id: CodecID) -> Option<FFmpegHardwareDecoderBackend> {
    match codec_id {
        CodecID::VP9 | CodecID::AV1 => {
            FFmpegHardwareDecoderBackend::for_library(FFmpegHardwareAcceleration::VAAPI, FFmpegHardwareLibrary::Bundled)
        }
        CodecID::H264 | CodecID::H265 => {
            FFmpegHardwareDecoderBackend::for_library(FFmpegHardwareAcceleration::VAAPI, FFmpegHardwareLibrary::System)
        }
        _ => None,
    }
}

// Each codec's feature depends on the feature of the FFmpeg that decodes it.
fn may_decode(codec_id: CodecID) -> bool {
    let feature = match codec_id {
        CodecID::VP9 => Some(PlatformFeature::VAAPIVideoBundledFFmpegVP9),
        CodecID::AV1 => Some(PlatformFeature::VAAPIVideoBundledFFmpegAV1),
        CodecID::H264 => Some(PlatformFeature::VAAPIVideoSystemFFmpegH264),
        CodecID::H265 => Some(PlatformFeature::VAAPIVideoSystemFFmpegH265),
        _ => None,
    };
    feature.is_some_and(process_feature_is_enabled)
}

fn surface_from_dma_buf(surface: FFmpegHardwareSurface) -> DecoderErrorOr<Arc<VideoSurface>> {
    let FFmpegHardwareSurface::DmaBuf { id, dma_buf } = surface;
    match VideoSurface::create_from_dma_buf(id, dma_buf) {
        Ok(surface) => Ok(Arc::new(surface)),
        Err(error) => Err(DecoderError::format(
            DecoderErrorCategory::Memory,
            format_args!("Could not create a surface for a decoded image: {error}"),
        )),
    }
}

fn capabilities_with_backend(
    backend: FFmpegHardwareDecoderBackend,
    codec: &ParsedCodec,
) -> Option<DecoderCapabilities> {
    let display = VAAPIDisplay::the()?;
    if !backend.has_decoder(codec.codec_id()) {
        return None;
    }
    if !display.decodes(codec) {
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
    if VAAPIDisplay::the().is_none() {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "No VA-API display can decode video in this process",
        ));
    }
    // The checks that depend on the stream's profile use the one its configuration names, if it has one.
    let codec = parse_configuration_record(codec_id, codec_initialization_data).unwrap_or(ParsedCodec::new(codec_id));
    if capabilities_with_backend(backend, &codec).is_none() {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("The VA-API driver cannot decode codec {codec_id} with this FFmpeg"),
        ));
    }

    Ok(Box::new(FFmpegHardwareVideoDecoder::try_create(
        backend,
        "VA-API",
        "VAAPIDecode",
        surface_from_dma_buf,
        codec_id,
        codec_initialization_data,
    )?))
}

// Decodes through FFmpeg's VA-API hardware acceleration: VP9 and AV1 with the bundled FFmpeg, and H.264 and HEVC,
// which we ship no decoders for, with the system's.
pub struct FFmpegVAAPIVideoDecoder;

impl FFmpegVAAPIVideoDecoder {
    pub fn capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        // A process with no display has not necessarily set its features up either.
        VAAPIDisplay::the()?;
        let codec_id = codec.codec_id();
        if !may_decode(codec_id) {
            return None;
        }
        let backend = backend_for(codec_id)?;
        capabilities_with_backend(backend, codec)
    }

    pub fn try_create(codec_id: CodecID, codec_initialization_data: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
        if VAAPIDisplay::the().is_none() {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No VA-API display can decode video in this process",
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
                format_args!("No FFmpeg can decode codec {codec_id} through VA-API"),
            ));
        };
        try_create_with_backend(backend, codec_id, codec_initialization_data)
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;

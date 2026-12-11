/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(windows)]
use crate::ffmpeg::ffmpeg_d3d12va_video_decoder::FFmpegD3D12VAVideoDecoder;
#[cfg(target_os = "linux")]
use crate::ffmpeg::ffmpeg_vaapi_video_decoder::FFmpegVAAPIVideoDecoder;
use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
#[cfg(target_os = "linux")]
use crate::ffmpeg::ffmpeg_vulkan_video_decoder::FFmpegVulkanVideoDecoder;
#[cfg(target_os = "linux")]
use crate::ffmpeg::system_ffmpeg_decoders;
#[cfg(target_os = "macos")]
use crate::video_toolbox::video_toolbox_video_decoder::VideoToolboxVideoDecoder;
#[cfg(windows)]
use crate::windows_media_foundation::windows_media_foundation_video_decoder::{
    Mode, WindowsMediaFoundationVideoDecoder,
};
#[cfg(windows)]
use libmedia_rust::codec_id::CodecID;
#[cfg(windows)]
use libmedia_rust::codec_parameters::ParsedCodec;
#[cfg(windows)]
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
#[cfg(windows)]
use libmedia_rust::decoder_error::DecoderErrorOr;
#[cfg(windows)]
use libmedia_rust::video_decoder::VideoDecoder;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;

#[cfg(windows)]
fn windows_media_foundation_software_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    WindowsMediaFoundationVideoDecoder::capabilities(codec, Mode::Software)
}

#[cfg(windows)]
fn create_windows_media_foundation_software_video_decoder(
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    Ok(Box::new(WindowsMediaFoundationVideoDecoder::try_create(
        codec_id,
        codec_initialization_data,
        Mode::Software,
    )?))
}

#[cfg(windows)]
fn windows_media_foundation_direct3d12_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    WindowsMediaFoundationVideoDecoder::capabilities(codec, Mode::Direct3D12)
}

#[cfg(windows)]
fn create_windows_media_foundation_direct3d12_video_decoder(
    codec_id: CodecID,
    codec_initialization_data: &[u8],
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    Ok(Box::new(WindowsMediaFoundationVideoDecoder::try_create(
        codec_id,
        codec_initialization_data,
        Mode::Direct3D12,
    )?))
}

pub fn ffmpeg_video_decoders() -> &'static [VideoDecoderRegistration] {
    static DECODERS: &[VideoDecoderRegistration] = &[
        VideoDecoderRegistration::Functions {
            capabilities: FFmpegVideoDecoder::capabilities,
            create: FFmpegVideoDecoder::try_create,
        },
        #[cfg(target_os = "linux")]
        VideoDecoderRegistration::Functions {
            capabilities: system_ffmpeg_decoders::system_ffmpeg_video_decoder_capabilities,
            create: system_ffmpeg_decoders::create_system_ffmpeg_video_decoder,
        },
    ];
    DECODERS
}

// The hardware decoders of this crate, which a decoder server hosts.
pub fn hardware_video_decoders() -> &'static [VideoDecoderRegistration] {
    static DECODERS: &[VideoDecoderRegistration] = &[
        #[cfg(target_os = "macos")]
        VideoDecoderRegistration::Functions {
            capabilities: VideoToolboxVideoDecoder::capabilities,
            create: VideoToolboxVideoDecoder::try_create,
        },
        #[cfg(windows)]
        VideoDecoderRegistration::Functions {
            capabilities: windows_media_foundation_direct3d12_capabilities,
            create: create_windows_media_foundation_direct3d12_video_decoder,
        },
        #[cfg(windows)]
        VideoDecoderRegistration::Functions {
            capabilities: FFmpegD3D12VAVideoDecoder::capabilities,
            create: FFmpegD3D12VAVideoDecoder::try_create,
        },
        #[cfg(target_os = "linux")]
        VideoDecoderRegistration::Functions {
            capabilities: FFmpegVAAPIVideoDecoder::capabilities,
            create: FFmpegVAAPIVideoDecoder::try_create,
        },
        #[cfg(target_os = "linux")]
        VideoDecoderRegistration::Functions {
            capabilities: FFmpegVulkanVideoDecoder::capabilities,
            create: FFmpegVulkanVideoDecoder::try_create,
        },
    ];
    DECODERS
}

// The decoders of the platform's media frameworks that decode in software, which the MediaServer hosts before FFmpeg's.
pub fn platform_software_video_decoders() -> &'static [VideoDecoderRegistration] {
    static DECODERS: &[VideoDecoderRegistration] = &[
        #[cfg(windows)]
        VideoDecoderRegistration::Functions {
            capabilities: windows_media_foundation_software_capabilities,
            create: create_windows_media_foundation_software_video_decoder,
        },
    ];
    DECODERS
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::ffi;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistration;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
#[cfg(target_os = "macos")]
use libmediadecoders_rust::audio_toolbox::audio_toolbox_audio_decoder::AudioToolboxAudioDecoder;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
#[cfg(target_os = "linux")]
use libmediadecoders_rust::ffmpeg::system_ffmpeg_decoders;
#[cfg(windows)]
use libmediadecoders_rust::windows_media_foundation::windows_media_foundation_audio_decoder::WindowsMediaFoundationAudioDecoder;
use std::sync::OnceLock;

pub fn platform_software_video_decoders() -> &'static [VideoDecoderRegistration] {
    static DECODERS: OnceLock<Vec<VideoDecoderRegistration>> = OnceLock::new();
    DECODERS.get_or_init(|| {
        let mut decoders = libmediadecoders_rust::decoder_registrations::platform_software_video_decoders().to_vec();
        decoders.extend_from_slice(ffi::platform_software_video_decoders());
        decoders
    })
}

pub fn audio_decoders() -> &'static [AudioDecoderRegistration] {
    static DECODERS: &[AudioDecoderRegistration] = &[
        #[cfg(target_os = "macos")]
        AudioDecoderRegistration::Functions {
            capabilities: AudioToolboxAudioDecoder::capabilities,
            create: AudioToolboxAudioDecoder::try_create,
        },
        #[cfg(windows)]
        AudioDecoderRegistration::Functions {
            capabilities: WindowsMediaFoundationAudioDecoder::capabilities,
            create: WindowsMediaFoundationAudioDecoder::try_create,
        },
        AudioDecoderRegistration::Functions {
            capabilities: FFmpegAudioDecoder::capabilities,
            create: FFmpegAudioDecoder::try_create,
        },
        #[cfg(target_os = "linux")]
        AudioDecoderRegistration::Functions {
            capabilities: system_ffmpeg_decoders::system_ffmpeg_audio_decoder_capabilities,
            create: system_ffmpeg_decoders::create_system_ffmpeg_audio_decoder,
        },
    ];
    DECODERS
}

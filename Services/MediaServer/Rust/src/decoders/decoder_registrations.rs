/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#[cfg(target_os = "macos")]
use crate::decoders::audio_toolbox::audio_toolbox_audio_decoder::AudioToolboxAudioDecoder;
use crate::decoders::ffi;
use crate::decoders::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use crate::decoders::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
#[cfg(target_os = "linux")]
use crate::decoders::ffmpeg::system_ffmpeg_decoders;
use libmedia_rust::audio_decoder_registry::AudioDecoderRegistration;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;
use std::sync::OnceLock;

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

pub fn platform_software_video_decoders() -> &'static [VideoDecoderRegistration] {
    ffi::platform_software_video_decoders()
}

pub fn audio_decoders() -> &'static [AudioDecoderRegistration] {
    static DECODERS: OnceLock<Vec<AudioDecoderRegistration>> = OnceLock::new();
    DECODERS.get_or_init(|| {
        let mut decoders = Vec::new();
        #[cfg(target_os = "macos")]
        decoders.push(AudioDecoderRegistration::Functions {
            capabilities: AudioToolboxAudioDecoder::capabilities,
            create: AudioToolboxAudioDecoder::try_create,
        });
        decoders.extend_from_slice(ffi::audio_decoders());
        decoders.push(AudioDecoderRegistration::Functions {
            capabilities: FFmpegAudioDecoder::capabilities,
            create: FFmpegAudioDecoder::try_create,
        });
        #[cfg(target_os = "linux")]
        decoders.push(AudioDecoderRegistration::Functions {
            capabilities: system_ffmpeg_decoders::system_ffmpeg_audio_decoder_capabilities,
            create: system_ffmpeg_decoders::create_system_ffmpeg_audio_decoder,
        });
        decoders
    })
}

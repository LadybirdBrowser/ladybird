/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffmpeg::ffmpeg_video_decoder::FFmpegVideoDecoder;
#[cfg(target_os = "linux")]
use crate::ffmpeg::system_ffmpeg_decoders;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;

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

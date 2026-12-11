/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::alpha_video_decoders::alpha_video_decoders;
use crate::decoders::decoder_registrations;
use crate::decoders::raw_yuv_video_decoder::RawYUVVideoDecoder;
use crate::decoders::registry::{install_audio_decoders, install_video_decoders};
use crate::remote_video_decoder::RemoteVideoDecoder;
use libmedia_rust::video_decoder_registry::{DelegatedVideoDecoderSet, VideoDecoderRegistration, VideoDecoderSet};
use libmediadecoders_rust::decoder_registrations::{ffmpeg_video_decoders, platform_software_video_decoders};

// The decoders hosted by the VideoDecoderServer, reached through RemoteVideoDecoder.
pub fn remote_video_decoders() -> DelegatedVideoDecoderSet {
    DelegatedVideoDecoderSet {
        capabilities: RemoteVideoDecoder::capabilities,
        create: RemoteVideoDecoder::try_create,
    }
}

// Decoders of uncompressed video, which only copy it.
pub fn raw_video_decoders() -> &'static [VideoDecoderRegistration] {
    static DECODERS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
        capabilities: RawYUVVideoDecoder::capabilities,
        create: RawYUVVideoDecoder::create,
    }];
    &DECODERS
}

// Installs the decoders that the MediaServer uses, in priority order.
pub fn install_media_server_decoders() {
    install_video_decoders(vec![
        VideoDecoderSet::Registrations(raw_video_decoders()),
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        VideoDecoderSet::Delegated(remote_video_decoders()),
        VideoDecoderSet::Registrations(platform_software_video_decoders()),
        VideoDecoderSet::Registrations(ffmpeg_video_decoders()),
    ]);
    install_audio_decoders(vec![decoder_registrations::audio_decoders()]);
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;

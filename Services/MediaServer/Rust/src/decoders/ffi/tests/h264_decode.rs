/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022, Gregory Bertilson <zaggy1024@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::ffi::ffmpeg_video_decoders;
use crate::decoders::ffi::load_bundled_ffmpeg;
use crate::tests::streams::decode_video;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::video_decoder_registry::VideoDecoderRegistration;

// H.264 is left out of the bundled FFmpeg, so these run against whatever system libavcodec decodes it.
fn h264_registration() -> Option<&'static VideoDecoderRegistration> {
    load_bundled_ffmpeg().unwrap();
    let h264 = ParsedCodec::new(CodecID::H264);
    let registration = ffmpeg_video_decoders()
        .iter()
        .find(|registration| registration.capabilities(&CodecQuery::new(&h264)).is_some());
    if registration.is_none() {
        eprintln!("No system FFmpeg decodes H.264, skipping");
    }
    registration
}

#[test]
fn avc_in_matroska() {
    let Some(registration) = h264_registration() else {
        return;
    };
    decode_video("./avc_in_matroska.mkv", 50, |track| {
        registration.create(CodecID::H264, track.codec_private_data()).unwrap()
    });
}

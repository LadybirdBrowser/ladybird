/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2024, Lee Hanken <github-12-2017-ds8@leehanken.uk>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::read_test_file;
use crate::tests::streams::*;
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;

// 5 seconds, 16-bit audio samples

fn decode_audio(
    path: &str,
    sample_rate: u32,
    channel_count: u8,
    expected_frame_count: usize,
    expected_channel_map: Option<ChannelMap>,
) {
    let _installed_decoders = install_audio_decoders_for_test();
    crate::tests::streams::decode_audio(
        path,
        sample_rate,
        channel_count,
        expected_frame_count,
        expected_channel_map,
        None,
    );
}

#[test]
fn mono_8khz() {
    decode_audio("WAV/tone_8000_mono.wav", 8000, 1, 40000, None);
}

#[test]
fn stereo_8khz() {
    decode_audio("WAV/tone_8000_stereo.wav", 8000, 2, 40000, None);
}

#[test]
fn mono_11khz() {
    decode_audio("WAV/tone_11025_mono.wav", 11025, 1, 55125, None);
}

#[test]
fn stereo_11khz() {
    decode_audio("WAV/tone_11025_stereo.wav", 11025, 2, 55125, None);
}

#[test]
fn mono_16khz() {
    decode_audio("WAV/tone_16000_mono.wav", 16000, 1, 80000, None);
}

#[test]
fn stereo_16khz() {
    decode_audio("WAV/tone_16000_stereo.wav", 16000, 2, 80000, None);
}

#[test]
fn mono_22khz() {
    decode_audio("WAV/tone_22050_mono.wav", 22050, 1, 110_250, None);
}

#[test]
fn stereo_22khz() {
    decode_audio("WAV/tone_22050_stereo.wav", 22050, 2, 110_250, None);
}

#[test]
fn mono_44khz() {
    decode_audio("WAV/tone_44100_mono.wav", 44100, 1, 220_500, None);
}

#[test]
fn stereo_44khz() {
    decode_audio("WAV/tone_44100_stereo.wav", 44100, 2, 220_500, None);
}

#[test]
fn stereo_8khz_24bit() {
    decode_audio("WAV/voices_8000_stereo_int24.wav", 8000, 2, 23493, None);
}

#[test]
fn underspecified_5_1_44khz() {
    decode_audio(
        "WAV/tone_44100_5_1_underspecified.wav",
        44100,
        6,
        44100,
        Some(ChannelMap::surround_5_1()),
    );
}

#[test]
fn decoding_an_entire_stream_refuses_audio_past_the_size_limit() {
    let _installed_decoders = install_audio_decoders_for_test();
    let data = read_test_file("WAV/tone_8000_mono.wav");
    let decode_with_limit = |maximum_decoded_byte_count: usize| {
        let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_buffer(&data);
        decode_entire_audio_stream(&stream, None, maximum_decoded_byte_count)
    };

    const DECODED_BYTE_COUNT: usize = 40000 * size_of::<f32>();
    let decoded = decode_with_limit(DECODED_BYTE_COUNT);
    assert!(decoded.is_ok());
    assert_eq!(decoded.unwrap().channels.first().unwrap().len(), 40000);

    let refused = decode_with_limit(DECODED_BYTE_COUNT - size_of::<f32>());
    assert_eq!(refused.err().unwrap().category(), DecoderErrorCategory::Memory);
}

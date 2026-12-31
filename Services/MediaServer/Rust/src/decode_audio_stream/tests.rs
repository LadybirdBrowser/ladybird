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
use ak::time::Duration;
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
        let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&data);
        decode_entire_audio_stream(&stream, None, maximum_decoded_byte_count)
    };

    const DECODED_BYTE_COUNT: usize = 40000 * size_of::<f32>();
    let decoded = decode_with_limit(DECODED_BYTE_COUNT);
    assert!(decoded.is_ok());
    assert_eq!(decoded.unwrap().channels.first().unwrap().len(), 40000);

    let refused = decode_with_limit(DECODED_BYTE_COUNT - size_of::<f32>());
    assert_eq!(refused.err().unwrap().category(), DecoderErrorCategory::Memory);
}

#[test]
fn mp4_sample_table_already_excludes_the_final_mp3_padding() {
    // stts gives the final 1152-sample packet only 1006 ticks, ending exactly at the edit boundary.
    let stream = load_test_file("mp3-short-final-sample.mp4");
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    let track = demuxer.get_tracks_for_type(TrackType::Audio).unwrap().remove(0);
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    let first = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first.presentation_timestamp().to_time_units(1, 44100), -1105);
    assert_eq!(first.presented_duration().to_time_units(1, 44100), 47);
    let middle = reader.get_next_sample_for_track().unwrap();
    assert_eq!(middle.presented_duration(), middle.duration());
    let last = reader.get_next_sample_for_track().unwrap();
    assert_eq!(last.duration().to_time_units(1, 44100), 1006);
    assert_eq!(last.presented_end_timestamp(), Duration::from_milliseconds(50));
    let _installed_decoders = install_audio_decoders_for_test();
    let stream: Arc<dyn MediaStream> = stream;
    let decoded = decode_entire_audio_stream(&stream, None, usize::MAX).unwrap();
    assert_eq!(decoded.channels[0].len(), 2205);
}

#[test]
fn aac_edit_excludes_priming_and_the_unused_part_of_the_final_packet() {
    let path = "aac-priming.m4a";
    let stream = load_test_file(path);
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    assert_eq!(
        demuxer.total_duration().unwrap(),
        ak::time::Duration::from_milliseconds(50)
    );
    let track = demuxer.get_tracks_for_type(TrackType::Audio).unwrap().remove(0);
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    let first = reader.get_next_sample_for_track().unwrap();
    assert_eq!(first.presentation_timestamp().to_time_units(1, 44100), -1024);
    assert_eq!(first.presented_duration(), Duration::zero());
    for _ in 0..2 {
        assert_eq!(
            reader
                .get_next_sample_for_track()
                .unwrap()
                .duration()
                .to_time_units(1, 44100),
            1024
        );
    }
    let last = reader.get_next_sample_for_track().unwrap();
    assert_eq!(last.presented_duration().to_time_units(1, 44100), 157);
    assert_eq!(last.presented_end_timestamp(), Duration::from_milliseconds(50));

    let _installed_decoders = install_audio_decoders_for_test();
    if crate::decoders::registry::audio_decoder_capabilities(track.parsed_codec()).is_none() {
        libmedia_rust::test_support::skip_unless_decoders_are_required("No system AAC decoder");
        return;
    }
    let stream: Arc<dyn MediaStream> = stream;
    let decoded = decode_entire_audio_stream(&stream, None, usize::MAX).unwrap();
    assert_eq!(decoded.channels[0].len(), 2205);
    assert!(decoded.channels[0][..32].iter().any(|sample| sample.abs() > 0.08));
    crate::tests::streams::decode_audio(path, 44100, 1, 2205, None, None);
}

#[test]
fn mp3_padding_can_span_more_than_one_packet() {
    let path = "one-sample.mp3";
    let stream = load_test_file(path);
    let demuxer = crate::tests::streams::create_demuxer(&stream);
    assert_eq!(
        demuxer.total_duration().unwrap(),
        ak::time::Duration::from_time_units(1, 1, 44100)
    );
    let _installed_decoders = install_audio_decoders_for_test();
    let stream: Arc<dyn MediaStream> = stream;
    let decoded = decode_entire_audio_stream(&stream, None, usize::MAX).unwrap();
    assert_eq!(decoded.channels[0].len(), 1);
    crate::tests::streams::decode_audio(path, 44100, 1, 1, None, None);
}

#[test]
fn offline_sequencing_starts_at_zero_and_charges_silence_to_the_limit() {
    let mut data = DecodedAudioData::default();
    let mut block = AudioBlock::default();
    let spec = SampleSpecification::new(48000, ChannelMap::mono());
    block.initialize_at_frame_index(spec, -1, 3);
    block.channel_data_mut(0).copy_from_slice(&[1.0, 2.0, 3.0]);
    let limit = 8 * size_of::<f32>();
    append_block_samples(&block, &mut data, limit).unwrap();
    append_block_samples(&block, &mut data, limit).unwrap();
    block.set_first_frame_index(1);
    append_block_samples(&block, &mut data, limit).unwrap();
    block.set_first_frame_index(5);
    append_block_samples(&block, &mut data, limit).unwrap();
    assert_eq!(data.channels[0], [2.0, 3.0, 2.0, 3.0, 0.0, 1.0, 2.0, 3.0]);
    block.set_first_frame_index(1000000);
    assert_eq!(
        append_block_samples(&block, &mut data, limit).unwrap_err().category(),
        DecoderErrorCategory::Memory
    );
}

#[test]
fn offline_decode_drains_opus_before_switching_to_vorbis() {
    let _installed_decoders = install_audio_decoders_for_test();
    let stream: Arc<dyn MediaStream> = load_test_file("Ogg/chained_opus_then_vorbis.ogg");
    let decoded = decode_entire_audio_stream(&stream, Some(48000), usize::MAX).unwrap();
    let samples = &decoded.channels[0];
    const OPUS_FRAMES: usize = 48240;
    const VORBIS_FRAMES: usize = 48000;
    assert_eq!(samples.len(), OPUS_FRAMES + VORBIS_FRAMES);
    assert!(samples[..OPUS_FRAMES].iter().any(|sample| sample.abs() > 0.01));
    assert!(samples[OPUS_FRAMES..].iter().any(|sample| sample.abs() > 0.01));
}

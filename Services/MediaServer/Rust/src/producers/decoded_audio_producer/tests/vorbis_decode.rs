/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::decoder_registrations::audio_decoders;
use crate::tests::read_test_file;
use crate::tests::streams::*;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track_type::TrackType;
use std::sync::Arc;

// Where FFmpeg's decoder is among the audio decoders, which each platform's own decoder comes before.
#[cfg(any(target_os = "macos", windows))]
const FFMPEG_AUDIO_DECODER_INDEX: usize = 1;
#[cfg(not(any(target_os = "macos", windows)))]
const FFMPEG_AUDIO_DECODER_INDEX: usize = 0;

#[test]
fn _44_1khz_stereo() {
    let _installed_decoders = install_audio_decoders_for_test();
    decode_audio("vorbis/44_1Khz_stereo.ogg", 44100, 2, 352_800, None, None);
}

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    let _installed_decoders = install_audio_decoders_for_test();
    let stream: Arc<dyn MediaStream> =
        IncrementallyPopulatedStream::create_from_data(&read_test_file("vorbis/44_1Khz_stereo.ogg"));
    let demuxer = libmedia_rust::demuxer_registry::create_demuxer(&stream).unwrap();
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());
    let track = &tracks[0];
    let mut track_reader = demuxer.create_context_for_track(track).unwrap();

    let first_frame = track_reader.get_next_sample_for_track().unwrap();
    let second_frame = track_reader.get_next_sample_for_track().unwrap();
    let mut decoder = audio_decoders()[FFMPEG_AUDIO_DECODER_INDEX]
        .create(
            first_frame.codec_id(),
            &track.audio_data().sample_specification,
            first_frame.new_codec_configuration().unwrap(),
        )
        .unwrap();

    decoder.receive_coded_data(&first_frame).unwrap();
    decoder.signal_end_of_stream();

    let result = decoder.receive_coded_data(&second_frame);
    assert!(result.is_err());
    assert_eq!(result.unwrap_err().category(), DecoderErrorCategory::EndOfStream);

    decoder.flush();
    decoder.receive_coded_data(&first_frame).unwrap();
}

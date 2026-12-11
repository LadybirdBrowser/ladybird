/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2024, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::ffi::load_bundled_ffmpeg;
use crate::decoders::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use crate::decoders::ffmpeg::ffmpeg_video_decoder::tests::demux_preferred_track;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::track_type::TrackType;

#[test]
fn input_after_the_end_of_stream_is_rejected_until_flushed() {
    let mut demuxed = demux_preferred_track("vorbis/44_1Khz_stereo.ogg", TrackType::Audio);

    let first_frame = demuxed.next_sample();
    let second_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        first_frame.codec_id(),
        &demuxed.track.audio_data().sample_specification,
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

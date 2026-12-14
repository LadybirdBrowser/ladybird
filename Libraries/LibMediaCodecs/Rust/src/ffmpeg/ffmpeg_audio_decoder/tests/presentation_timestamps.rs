/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::load_bundled_ffmpeg;
use crate::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use crate::ffmpeg::ffmpeg_video_decoder::tests::demux_preferred_track;
use ak::time::Duration;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::track_type::TrackType;

#[test]
fn frames_after_the_first_of_a_packet_follow_on_from_the_previous_frame() {
    let mut demuxed = demux_preferred_track("buffered-ranges/tone.mp3", TrackType::Audio);
    let first_frame = demuxed.next_sample();
    let second_frame = demuxed.next_sample();
    let third_frame = demuxed.next_sample();
    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        first_frame.codec_id(),
        &demuxed.track.audio_data().sample_specification,
        first_frame.new_codec_configuration().unwrap_or_default(),
    )
    .unwrap();

    // The second and third MP3 frames go in one packet, so the decoder outputs two frames for it.
    let mut joined_data = second_frame.data().to_vec();
    joined_data.extend_from_slice(third_frame.data());
    let joined_frame = second_frame.with_data(joined_data.into_boxed_slice(), None);

    let mut block_start_timestamps = Vec::new();
    let mut block = Box::<AudioBlock>::default();
    for coded_frame in [&first_frame, &joined_frame] {
        decoder.receive_coded_data(coded_frame).unwrap();
        while decoder.write_next_block(&mut block).is_ok() {
            block_start_timestamps.push(block.media_time_start());
        }
    }

    assert_eq!(
        block_start_timestamps,
        [
            Duration::zero(),
            Duration::from_milliseconds(24),
            Duration::from_milliseconds(48)
        ]
    );
}

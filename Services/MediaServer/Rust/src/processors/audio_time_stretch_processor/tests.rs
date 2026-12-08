/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![cfg(cpp_media_libraries)]

use super::*;
use crate::processors::audio_mixer::tests::seek_to_resume_and_pump_until_data;
use crate::producers::decoded_audio_producer::{DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT, DecodedAudioProducer};
use crate::tests::streams::*;
use crate::tests::*;
use libmedia_rust::audio_block_timing::AudioBlockTiming;
use libmedia_rust::track_type::TrackType;

#[test]
fn audio_time_stretch_processor_forwards_a_suspended_input() {
    let _installed_decoders = install_audio_decoders_for_test();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());

    let producer =
        DecodedAudioProducer::try_create(event_loop.handle(), &demuxer, &tracks[0], SHORT_AUTO_SUSPEND_TIMEOUT)
            .unwrap();

    let stretcher = AudioTimeStretchProcessor::create();
    stretcher
        .set_output_sample_specification(tracks[0].audio_data().sample_specification)
        .unwrap();
    stretcher
        .connect_input(&(producer.clone() as Arc<dyn AudioProducer>))
        .unwrap();
    stretcher.start();

    // Leave the output unconsumed, so that the suspension arrives while data is buffered.
    assert!(seek_to_resume_and_pump_until_data(
        &event_loop,
        &*stretcher,
        Duration::zero()
    ));

    assert!(event_loop.pump_until(
        || {
            sleep_past_the_idle_timeout();
            let mut status = PipelineStatus::Pending;
            producer.peek(&mut |output| status = output.status);
            status == PipelineStatus::Suspended
        },
        TEST_TIME_LIMIT
    ));

    // The stretcher drops what it holds and reports the suspension, leaving the resume to its consumer's seek.
    let mut status = PipelineStatus::Pending;
    let mut has_block = true;
    stretcher.peek(&mut |output| {
        status = output.status;
        has_block = output.block.is_some();
    });
    assert_eq!(status, PipelineStatus::Suspended);
    assert!(!has_block);

    assert!(seek_to_resume_and_pump_until_data(
        &event_loop,
        &*stretcher,
        Duration::zero()
    ));
}

// The output frame is numbered apart from the media time once it ran at a rate other than 1, so a seek that continues
// an already written output must keep numbering from that output.
#[test]
fn audio_time_stretch_processor_continues_output_at_the_requested_frame() {
    let _installed_decoders = install_audio_decoders_for_test();
    let event_loop = ManuallyPumpedEventLoop::create();

    let stream = load_test_file("WAV/tone_44100_stereo.wav");
    let demuxer = create_demuxer(&stream);
    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert!(!tracks.is_empty());
    let producer = DecodedAudioProducer::try_create(
        event_loop.handle(),
        &demuxer,
        &tracks[0],
        DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
    )
    .unwrap();

    let stretcher = AudioTimeStretchProcessor::create();
    stretcher
        .set_output_sample_specification(tracks[0].audio_data().sample_specification)
        .unwrap();
    stretcher.connect_input(&(producer as Arc<dyn AudioProducer>)).unwrap();
    stretcher.set_playback_rate(2.0);
    stretcher.start();

    let media_target = Duration::from_seconds(1);
    let output_frame: i64 = 10_000;
    stretcher.seek_continuing_at_output_frame(media_target, output_frame);

    let mut timing_at_output_frame: Option<AudioBlockTiming> = None;
    assert!(event_loop.pump_until(
        || {
            let mut timing = None;
            stretcher.peek(&mut |output| {
                if output.status == PipelineStatus::HaveData {
                    timing = Some(*output.block.unwrap().timing());
                }
            });
            let Some(timing) = timing else {
                return false;
            };
            stretcher.consume();
            if timing.end_frame_index() <= output_frame {
                return false;
            }
            timing_at_output_frame = Some(timing);
            true
        },
        TEST_TIME_LIMIT
    ));
    let timing_at_output_frame = timing_at_output_frame.unwrap();
    assert!(timing_at_output_frame.contains_frame_index(output_frame));
    let media_time_at_output_frame = timing_at_output_frame.media_time_at_frame_index(output_frame);
    assert!(media_time_at_output_frame > media_target - Duration::from_milliseconds(2));
    assert!(media_time_at_output_frame < media_target + Duration::from_milliseconds(2));
}

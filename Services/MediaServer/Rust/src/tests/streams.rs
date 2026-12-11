/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use libmedia_rust::test_support::streams::*;

#[cfg(cpp_media_libraries)]
pub use audio_decoding::*;

// The helpers that decode audio, which need the C++ decoders.
#[cfg(cpp_media_libraries)]
mod audio_decoding {
    use super::load_test_file;
    use crate::decoders::decoder_registrations::audio_decoders;
    use crate::decoders::registry::install_audio_decoders;
    use crate::decoders::registry::tests::lock_installed_decoders_for_test;
    use crate::producers::decoded_audio_producer::{DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT, DecodedAudioProducer};
    use crate::tests::{ManuallyPumpedEventLoop, TimeLimit};
    use ak::time::Duration;
    use libaudio_rust::channel_map::ChannelMap;
    use libaudio_rust::sample_specification::SampleSpecification;
    use libcore_rust::test_support::TEST_TIME_LIMIT;
    use libmedia_rust::demuxer_registry::create_demuxer;
    use libmedia_rust::media_stream::MediaStream;
    use libmedia_rust::pipeline_status::PipelineStatus;
    use libmedia_rust::producers::audio_producer::AudioProducer;
    use libmedia_rust::track_type::TrackType;
    use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, MutexGuard};

    // The installed decoders belong to the process, so the test holds the lock that is returned for as long as it
    // decodes.
    pub fn install_audio_decoders_for_test() -> MutexGuard<'static, ()> {
        let installed_decoders_lock = lock_installed_decoders_for_test();
        load_bundled_ffmpeg().unwrap();
        install_audio_decoders(vec![audio_decoders()]);
        installed_decoders_lock
    }

    pub fn decode_audio(
        path: &str,
        sample_rate: u32,
        channel_count: u8,
        expected_frame_count: usize,
        expected_channel_map: Option<ChannelMap>,
        converted_sample_specification: Option<SampleSpecification>,
    ) {
        let event_loop = ManuallyPumpedEventLoop::create();

        let stream: Arc<dyn MediaStream> = load_test_file(path);
        let demuxer = create_demuxer(&stream).unwrap();
        let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
        assert!(!tracks.is_empty());
        let producer = DecodedAudioProducer::try_create(
            event_loop.handle(),
            &demuxer,
            &tracks[0],
            DEFAULT_AUTO_SUSPEND_IDLE_TIMEOUT,
        )
        .unwrap();
        if let Some(converted_sample_specification) = converted_sample_specification {
            producer
                .set_output_sample_specification(converted_sample_specification)
                .unwrap();
        }

        producer.set_error_handler(Some(Box::new(|_| {
            panic!("An error occurred while decoding.");
        })));
        producer.start();

        let time_limit = TimeLimit::start();

        let mut last_frame: i64 = 0;
        let mut frame_count: usize = 0;

        loop {
            let mut status = PipelineStatus::Pending;
            producer.peek(&mut |output| {
                status = output.status;
                if output.status != PipelineStatus::HaveData {
                    return;
                }
                let block = output.block.unwrap();
                assert!(!block.is_empty());
                assert_eq!(block.sample_rate(), sample_rate);
                assert_eq!(block.channel_count(), channel_count);
                if let Some(expected_channel_map) = &expected_channel_map {
                    assert_eq!(block.sample_specification().channel_map(), expected_channel_map);
                }

                assert!(frame_count == 0 || last_frame <= block.first_frame_index());
                last_frame = block.first_frame_index() + block.frame_count() as i64;

                frame_count += block.frame_count();
            });
            if status == PipelineStatus::HaveData {
                producer.consume();
            } else if status == PipelineStatus::EndOfStream {
                break;
            }

            assert!(!time_limit.has_passed(), "Decoding timed out.");

            event_loop.pump();
        }

        assert_eq!(frame_count, expected_frame_count);
    }

    // A stalled test thread can leave the producer idle long enough to suspend again before it peeks, and a consumer
    // that sees a suspension must seek again. This resumes from a seek as such a consumer would.
    // Returns whether a peek showed data, since the producer can suspend again and drop it before another peek.
    pub fn seek_to_resume_and_pump_until_woken_with_audio_data(
        event_loop: &ManuallyPumpedEventLoop,
        producer: &dyn AudioProducer,
        timestamp: Duration,
    ) -> bool {
        let mut peeked_data = false;
        let woken = Arc::new(AtomicBool::new(false));
        let handler_woken = woken.clone();
        producer.set_wake_handler(Some(Box::new(move || handler_woken.store(true, Ordering::SeqCst))));
        producer.seek(timestamp);
        event_loop.pump_until(
            || {
                if !woken.load(Ordering::SeqCst) {
                    return false;
                }
                woken.store(false, Ordering::SeqCst);
                let mut status = PipelineStatus::Pending;
                producer.peek(&mut |output| status = output.status);
                if status == PipelineStatus::Suspended {
                    producer.seek(timestamp);
                    return false;
                }
                if status != PipelineStatus::HaveData {
                    return false;
                }
                peeked_data = true;
                true
            },
            TEST_TIME_LIMIT,
        );
        producer.set_wake_handler(None);
        peeked_data
    }
}

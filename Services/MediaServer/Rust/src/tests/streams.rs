/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use libmedia_rust::test_support::streams::*;

use ak::time::Duration;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::containers::matroska::document::{
    TrackEntry, TrackType as TrackEntryType, codec_id_from_matroska_track_entry,
};
use libmedia_rust::containers::matroska::reader::Reader as MatroskaReader;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::video_decoder::{DecodeIntent, VideoDecoder};
use std::ops::ControlFlow;

pub fn decode_video(
    path: &str,
    expected_frame_count: usize,
    create_decoder: impl FnOnce(&TrackEntry) -> Box<dyn VideoDecoder>,
) {
    let stream = load_test_file(path);
    let matroska_reader = MatroskaReader::from_stream(&mut *stream.create_cursor()).unwrap();
    let mut video_track_entry: Option<TrackEntry> = None;
    matroska_reader
        .for_each_track_of_type(TrackEntryType::Video, &mut |track_entry| {
            video_track_entry = Some(track_entry.clone());
            Ok(ControlFlow::Break(()))
        })
        .unwrap();
    assert!(video_track_entry.is_some());
    let video_track_entry = video_track_entry.unwrap();

    let codec_id = codec_id_from_matroska_track_entry(&video_track_entry);
    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader
        .create_sample_iterator(Some(video_track_entry.track_number()))
        .unwrap();
    let mut frame_count: usize = 0;
    let mut decoder = create_decoder(&video_track_entry);

    let mut last_timestamp = Duration::min();

    while frame_count <= expected_frame_count {
        let block_result = iterator.next_block(&mut *cursor);
        if let Err(error) = &block_result
            && error.category() == DecoderErrorCategory::EndOfStream
        {
            assert_eq!(frame_count, expected_frame_count);
            return;
        }

        let block = block_result.unwrap();
        assert!(block.timestamp().is_some());
        let timestamp = block.timestamp().unwrap();
        let duration = block.duration().unwrap_or(Duration::zero());
        let flags = if block.only_keyframes() {
            FrameFlags::Keyframe
        } else {
            FrameFlags::None
        };
        let frames = iterator.get_frames(&mut *cursor, block).unwrap();
        for frame in frames {
            let coded_frame = CodedFrame::new(codec_id, timestamp, timestamp, duration, flags, frame, None);
            decoder.receive_coded_data(&coded_frame, DecodeIntent::Output).unwrap();
            loop {
                let decoded_frame_result = decoder.take_next_output(&ColorMetadata::default(), None);
                let decoded_frame = match decoded_frame_result {
                    Ok(decoded_frame) => decoded_frame,
                    Err(error) if error.category() == DecoderErrorCategory::NeedsMoreInput => break,
                    Err(_) => unreachable!(),
                };

                assert!(last_timestamp <= decoded_frame.timestamp());
                last_timestamp = decoded_frame.timestamp();
            }
            frame_count += 1;
        }
    }

    unreachable!();
}

#[cfg(cpp_media_libraries)]
pub use audio_decoding::*;

// The helpers that decode audio, which need the C++ decoders.
#[cfg(cpp_media_libraries)]
mod audio_decoding {
    use super::load_test_file;
    use crate::decoders::decoder_registrations::audio_decoders;
    use crate::decoders::ffi::load_bundled_ffmpeg;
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

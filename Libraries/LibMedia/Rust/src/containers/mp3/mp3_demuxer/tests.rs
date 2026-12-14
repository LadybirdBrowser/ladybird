/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::ReadBlocked;
use crate::test_support::streams::{TransientlyAbortingStream, load_test_file};
use std::sync::atomic::{AtomicBool, Ordering};

fn create_demuxer(path: &str) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = load_test_file(path);
    MP3Demuxer::from_stream(&stream).unwrap()
}

fn expect_durations_within(left: Duration, right: Duration, tolerance: Duration) {
    assert!(left - right < tolerance);
    assert!(right - left < tolerance);
}

fn audio_track(demuxer: &dyn Demuxer) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

fn create_demuxer_for(bytes: &[u8]) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(bytes);
    MP3Demuxer::from_stream(&stream).unwrap()
}

fn timestamps_of_every_frame(reader: &mut dyn DemuxerTrackReader) -> Vec<Duration> {
    let mut timestamps = Vec::new();
    loop {
        let frame = match reader.get_next_sample_for_track() {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        timestamps.push(frame.presentation_timestamp());
    }
    timestamps
}

fn expect_a_transient_abort_to_resume_with_its_frame(bytes: &[u8], aborted_read_position: usize) {
    let expected_timestamps = {
        let demuxer = create_demuxer_for(bytes);
        let (_, mut reader) = audio_track(&*demuxer);
        timestamps_of_every_frame(&mut *reader)
    };

    let stream = TransientlyAbortingStream::create(bytes.to_vec(), aborted_read_position, 0);
    let demuxer = MP3Demuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    let mut actual_timestamps = Vec::new();
    let mut aborted_read_count: usize = 0;
    loop {
        let frame = match reader.get_next_sample_for_track() {
            Ok(frame) => frame,
            Err(error) => {
                if error.category() != DecoderErrorCategory::Aborted {
                    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                    break;
                }
                aborted_read_count += 1;
                continue;
            }
        };
        actual_timestamps.push(frame.presentation_timestamp());
    }
    assert!(stream.has_aborted_a_read());
    assert_eq!(aborted_read_count, 1);
    assert_eq!(actual_timestamps, expected_timestamps);
}

fn expect_an_aborted_read_to_resume_with_its_frame(bytes: &[u8], initial_byte_count: usize) {
    let expected_timestamps = {
        let demuxer = create_demuxer_for(bytes);
        let (_, mut reader) = audio_track(&*demuxer);
        timestamps_of_every_frame(&mut *reader)
    };

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(bytes.len() as u64);
    stream.add_chunk_at(0, &bytes[..initial_byte_count]);

    let demuxer = MP3Demuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);
    let control = reader.control();

    let read_blocked = Arc::new(AtomicBool::new(false));
    let read_was_aborted = Arc::new(AtomicBool::new(false));
    {
        let read_blocked = read_blocked.clone();
        control.set_read_blocked_change_handler_for_track(Some(Box::new(move |blocked| {
            read_blocked.store(blocked == ReadBlocked::Yes, Ordering::SeqCst);
        })));
    }

    let reader_thread = {
        let read_was_aborted = read_was_aborted.clone();
        std::thread::spawn(move || {
            let mut actual_timestamps = Vec::new();
            loop {
                let frame = match reader.get_next_sample_for_track() {
                    Ok(frame) => frame,
                    Err(error) => {
                        assert_eq!(error.category(), DecoderErrorCategory::Aborted);
                        break;
                    }
                };
                actual_timestamps.push(frame.presentation_timestamp());
            }
            reader.control().reset_blocking_reads_aborted_for_track();
            read_was_aborted.store(true, Ordering::SeqCst);
            actual_timestamps.extend(timestamps_of_every_frame(&mut *reader));
            actual_timestamps
        })
    };

    while !read_blocked.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }
    control.set_blocking_reads_aborted_for_track();
    while !read_was_aborted.load(Ordering::SeqCst) && !reader_thread.is_finished() {
        std::hint::spin_loop();
    }

    stream.add_chunk_at(initial_byte_count as u64, &bytes[initial_byte_count..]);
    stream.close();
    let actual_timestamps = reader_thread.join().unwrap();

    assert_eq!(actual_timestamps, expected_timestamps);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SeekInterruption {
    AbortedReads,
    PermanentlyUnavailableData,
}

fn expect_an_interrupted_seek_to_keep_the_position(
    bytes: &[u8],
    available_byte_count: usize,
    interruption: SeekInterruption,
) {
    let expected_timestamps = {
        let demuxer = create_demuxer_for(bytes);
        let (_, mut reader) = audio_track(&*demuxer);
        timestamps_of_every_frame(&mut *reader)
    };

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.set_expected_size(bytes.len() as u64);
    stream.add_chunk_at(0, &bytes[..available_byte_count]);
    let demuxer = MP3Demuxer::from_stream(&(stream.clone() as Arc<dyn MediaStream>)).unwrap();
    let (_, mut reader) = audio_track(&*demuxer);

    const FRAMES_READ_BEFORE_SEEKING: usize = 3;
    for expected_timestamp in &expected_timestamps[..FRAMES_READ_BEFORE_SEEKING] {
        assert_eq!(
            reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
            *expected_timestamp
        );
    }

    let mut expected_category = DecoderErrorCategory::Aborted;
    if interruption == SeekInterruption::AbortedReads {
        reader.control().set_blocking_reads_aborted_for_track();
    } else {
        stream.make_missing_data_permanently_unavailable();
        expected_category = DecoderErrorCategory::PermanentlyUnavailable;
    }

    // The target lies in data the stream does not have, so the seek has to read it.
    let seek_result =
        reader.seek_to_most_recent_keyframe(*expected_timestamps.last().unwrap(), DemuxerSeekOptions::None);
    assert!(seek_result.is_err());
    if let Err(error) = seek_result {
        assert_eq!(error.category(), expected_category);
    }

    if interruption == SeekInterruption::AbortedReads {
        reader.control().reset_blocking_reads_aborted_for_track();
    }
    // A demuxer that moved into the missing data fails this read instead of waiting on it forever.
    stream.make_missing_data_permanently_unavailable();
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        expected_timestamps[FRAMES_READ_BEFORE_SEEKING]
    );
}

#[test]
fn demuxer_describes_the_only_track_of_the_stream() {
    let demuxer = create_demuxer("buffered-ranges/tone.mp3");

    assert!(demuxer.get_tracks_for_type(TrackType::Video).unwrap().is_empty());

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 48000);
    assert_eq!(tracks[0].audio_data().sample_specification.channel_count(), 2);
    assert_eq!(tracks[0].parsed_codec().codec_id(), CodecID::MP3);

    assert_eq!(demuxer.total_duration().unwrap(), Duration::from_milliseconds(8_040));
}

#[test]
fn demuxer_reads_every_frame_after_the_stream_info_frame() {
    let demuxer = create_demuxer("buffered-ranges/tone.mp3");
    let (_, mut reader) = audio_track(&*demuxer);

    let mut frame_count: usize = 0;
    let mut expected_timestamp = Duration::zero();
    loop {
        let frame = match reader.get_next_sample_for_track() {
            Ok(frame) => frame,
            Err(error) => {
                assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
                break;
            }
        };
        assert_eq!(frame.presentation_timestamp(), expected_timestamp);
        assert_eq!(frame.data().len(), 384);
        assert!(frame.is_keyframe());
        expected_timestamp += frame.duration();
        frame_count += 1;
    }

    // The Info frame describing the stream is not one of the 335 frames it counts.
    assert_eq!(frame_count, 335);
    assert_eq!(expected_timestamp, Duration::from_milliseconds(8_040));

    // The duration is what the frames of the stream add up to, because it also anchors the
    // interpolation that gives a time to every byte a scan has not reached. Trimming the samples an
    // encoder padded the stream with would take 40ms off this stream, and has to change both at
    // once or neither.
    expect_durations_within(
        expected_timestamp,
        demuxer.total_duration().unwrap(),
        Duration::from_milliseconds(1),
    );
}

#[test]
fn demuxer_seeks_to_the_frame_holding_a_timestamp() {
    let demuxer = create_demuxer("buffered-ranges/tone.mp3");
    let (_, mut reader) = audio_track(&*demuxer);

    let target = Duration::from_milliseconds(4_000);
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(target, DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );

    let frame = reader.get_next_sample_for_track().unwrap();
    assert!(frame.presentation_timestamp() <= target);
    assert!(frame.presentation_timestamp() + frame.duration() > target);

    // Seeking back to the start returns the first frame of the stream.
    assert_eq!(
        reader
            .seek_to_most_recent_keyframe(Duration::zero(), DemuxerSeekOptions::None)
            .unwrap(),
        DemuxerSeekResult::MovedPosition
    );
    assert_eq!(
        reader.get_next_sample_for_track().unwrap().presentation_timestamp(),
        Duration::zero()
    );
}

#[test]
fn demuxer_gives_every_frame_the_timestamp_of_the_samples_before_it() {
    // 128 kbps 44.1 kHz stereo Layer III frames without padding, which each occupy 417 bytes. A frame
    // lasts a fraction of a nanosecond longer than a whole number of nanoseconds.
    let mut bytes = Vec::new();
    for _ in 0..100 {
        bytes.push(0xFF);
        bytes.push(0xFB);
        bytes.push(0x90);
        bytes.push(0x00);
        bytes.resize(bytes.len() + 413, 0);
    }

    let demuxer = create_demuxer_for(&bytes);
    let (_, mut reader) = audio_track(&*demuxer);
    let timestamps = timestamps_of_every_frame(&mut *reader);
    assert_eq!(timestamps.len(), 100);
    for (index, timestamp) in timestamps.iter().enumerate() {
        assert_eq!(*timestamp, Duration::from_time_units(index as i64 * 1152, 1, 44100));
    }
}

#[test]
fn demuxer_reads_a_stream_that_describes_itself_with_nothing_but_frames() {
    let demuxer = create_demuxer("bbb_without_stream_info.mp3");
    let (_, mut reader) = audio_track(&*demuxer);

    let tracks = demuxer.get_tracks_for_type(TrackType::Audio).unwrap();
    assert_eq!(tracks[0].audio_data().sample_specification.sample_rate(), 44100);

    let mut frame_count: usize = 0;
    let mut summed_duration = Duration::zero();
    while let Ok(frame) = reader.get_next_sample_for_track() {
        summed_duration += frame.duration();
        frame_count += 1;
    }

    assert_eq!(frame_count, 385);

    // Without a frame count to read, the duration is extrapolated from the bitrate of the frames at
    // the start of the stream, so it only approaches the 10.057 seconds they add up to.
    expect_durations_within(
        summed_duration,
        demuxer.total_duration().unwrap(),
        Duration::from_milliseconds(10),
    );
}

#[test]
fn demuxer_reads_the_frames_that_resume_after_damage() {
    // 128 kbps 48 kHz stereo Layer III frames, which each occupy 384 bytes.
    let append_frames = |bytes: &mut Vec<u8>, count: usize| {
        for _ in 0..count {
            bytes.push(0xFF);
            bytes.push(0xFB);
            bytes.push(0x94);
            bytes.push(0x00);
            bytes.resize(bytes.len() + 380, 0);
        }
    };

    let mut bytes = Vec::new();
    append_frames(&mut bytes, 2);
    bytes.resize(bytes.len() + 500, 0);
    append_frames(&mut bytes, 3);

    let demuxer = create_demuxer_for(&bytes);
    let (_, mut reader) = audio_track(&*demuxer);

    let mut frame_count: usize = 0;
    while reader.get_next_sample_for_track().is_ok() {
        frame_count += 1;
    }
    assert_eq!(frame_count, 5);
}

#[test]
fn demuxer_declines_a_stream_that_holds_no_frames() {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&[0u8; 4096]);
    let demuxer = MP3Demuxer::from_stream(&stream);
    assert!(demuxer.is_err());
    assert_eq!(
        demuxer.err().unwrap().category(),
        DecoderErrorCategory::UnrecognizedFormat
    );
}

fn constant_bitrate_mp3_frames(count: usize) -> Vec<u8> {
    // 128 kbps 48 kHz stereo Layer III frames, which each occupy 384 bytes.
    let mut bytes = Vec::new();
    for _ in 0..count {
        bytes.push(0xFF);
        bytes.push(0xFB);
        bytes.push(0x94);
        bytes.push(0x00);
        bytes.resize(bytes.len() + 380, 0);
    }
    bytes
}

#[test]
fn demuxer_resumes_a_read_aborted_inside_a_frame_with_that_frame() {
    let bytes = constant_bitrate_mp3_frames(80);
    expect_an_aborted_read_to_resume_with_its_frame(&bytes, (40 * 384) + 100);
}

#[test]
fn demuxer_resumes_a_read_aborted_inside_a_frame_header_with_that_frame() {
    let bytes = constant_bitrate_mp3_frames(80);
    expect_an_aborted_read_to_resume_with_its_frame(&bytes, (40 * 384) + 2);
}

#[test]
fn demuxer_resumes_after_a_transient_abort() {
    let bytes = constant_bitrate_mp3_frames(80);
    expect_a_transient_abort_to_resume_with_its_frame(&bytes, 40 * 384);
}

#[test]
fn demuxer_keeps_its_position_when_a_seek_is_aborted() {
    let bytes = constant_bitrate_mp3_frames(80);
    expect_an_interrupted_seek_to_keep_the_position(&bytes, 40 * 384, SeekInterruption::AbortedReads);
}

#[test]
fn demuxer_keeps_its_position_when_a_seek_needs_permanently_unavailable_data() {
    let bytes = constant_bitrate_mp3_frames(80);
    expect_an_interrupted_seek_to_keep_the_position(&bytes, 40 * 384, SeekInterruption::PermanentlyUnavailableData);
}

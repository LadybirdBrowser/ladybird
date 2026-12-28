/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::containers::audio_frames::reader::Reader;
use crate::containers::mp3::MP3Demuxer;
use crate::containers::mp3::frame_header::FrameHeader;
use crate::decoder_error::DecoderErrorCategory;
use crate::demuxer::{Demuxer, DemuxerSeekOptions, DemuxerSeekResult, DemuxerTrackReader};
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::MediaStream;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::test_support::read_test_file;
use crate::test_support::streams::load_test_file;
use crate::track::Track;
use crate::track_type::TrackType;
use ak::time::Duration;
use std::sync::Arc;

fn create_demuxer(path: &str) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = load_test_file(path);
    MP3Demuxer::from_stream(&stream).unwrap()
}

fn create_demuxer_for(bytes: &[u8]) -> Arc<dyn Demuxer> {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(bytes);
    MP3Demuxer::from_stream(&stream).unwrap()
}

const FRAME_BYTE_SIZE: usize = 384;

// 128 kbps 48 kHz stereo Layer III frames, which each occupy 384 bytes.
fn append_frames(bytes: &mut Vec<u8>, count: usize) {
    for _ in 0..count {
        bytes.extend_from_slice(&[0xFF, 0xFB, 0x94, 0x00]);
        bytes.resize(bytes.len() + FRAME_BYTE_SIZE - 4, 0);
    }
}

fn read(bytes: &[u8]) -> Option<Reader<FrameHeader>> {
    Reader::from_stream(&mut ReadonlyBytesCursor::new(bytes)).unwrap()
}

fn audio_track(demuxer: &dyn Demuxer) -> (Track, Box<dyn DemuxerTrackReader>) {
    let track = demuxer.get_preferred_track_for_type(TrackType::Audio).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    (track, reader)
}

fn expect_durations_within(left: Duration, right: Duration, tolerance: Duration) {
    assert!(left - right < tolerance);
    assert!(right - left < tolerance);
}

#[test]
fn reader_takes_an_exact_duration_from_a_stream_info_frame() {
    let data = read_test_file("buffered-ranges/tone.mp3");
    let reader = Reader::<FrameHeader>::from_stream(&mut ReadonlyBytesCursor::new(&data)).unwrap();
    assert!(reader.is_some());
    let reader = reader.unwrap();

    assert!(reader.stream_info().is_some());
    assert_eq!(reader.stream_info().unwrap().frame_count, Some(335));
    assert_eq!(reader.frame_header().sample_rate, 48000);

    // The identification tag and the frame describing the stream both precede the audio.
    assert_eq!(reader.first_audio_frame_position(), 429);

    assert!(!reader.duration_is_estimated());
    assert_eq!(reader.duration(), Duration::from_milliseconds(8_040));
}

#[test]
fn reader_estimates_a_duration_without_a_stream_info_frame() {
    let data = read_test_file("bbb_without_stream_info.mp3");
    let reader = Reader::<FrameHeader>::from_stream(&mut ReadonlyBytesCursor::new(&data)).unwrap();
    assert!(reader.is_some());
    let reader = reader.unwrap();

    assert!(reader.stream_info().is_none());
    assert_eq!(reader.first_audio_frame_position(), 0);
    assert_eq!(reader.frame_header().sample_rate, 44100);

    // The file holds 385 frames of 443520 samples, or 10.0571 seconds, which the padding slots of
    // the scanned frames let the bitrate reproduce to within a fraction of a percent.
    assert!(reader.duration_is_estimated());
    assert!(reader.duration() > Duration::from_milliseconds(10_050));
    assert!(reader.duration() < Duration::from_milliseconds(10_065));
}

#[test]
fn reader_reports_what_it_scanned_of_a_stream_of_an_unknown_size() {
    let mut frames = Vec::new();
    append_frames(&mut frames, 3);

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &frames);

    let mut cursor = stream.create_cursor();
    cursor.set_is_blocking(false);

    // Nothing says how long the stream is, so the frames the scan walked are all there is to go on.
    let reader = Reader::<FrameHeader>::from_stream(&mut *cursor).unwrap();
    assert!(reader.is_some());
    let reader = reader.unwrap();
    assert!(reader.duration_is_estimated());
    assert_eq!(reader.duration(), Duration::from_time_units(3 * 1152, 1, 48_000));
}

#[test]
fn reader_searches_past_bytes_that_precede_the_audio() {
    // Sniffing has already identified the stream by the time a reader is made of it, so bytes that
    // a cut left ahead of the audio are searched past rather than taken as another format.
    let mut leading_zeroes = vec![0u8; 1000];
    append_frames(&mut leading_zeroes, 3);
    assert_eq!(read(&leading_zeroes).unwrap().first_audio_frame_position(), 1000);

    let mut leading_sync_codes = vec![0xFF; 64];
    append_frames(&mut leading_sync_codes, 3);
    assert_eq!(read(&leading_sync_codes).unwrap().first_audio_frame_position(), 64);
}

#[test]
fn reader_honors_the_size_an_identification_tag_declares() {
    let tag_size: usize = 2000;
    let mut tagged = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 15, 80];

    // Frames inside the tag would be found first if its declared size were ignored.
    append_frames(&mut tagged, 5);
    tagged.resize(10 + tag_size, 0);
    append_frames(&mut tagged, 3);

    assert_eq!(read(&tagged).unwrap().first_audio_frame_position(), 10 + tag_size);
}

#[test]
fn reader_needs_a_run_of_frames_wherever_it_has_to_search_for_them() {
    // Where the audio belongs, one frame is proof enough. Found among the bytes ahead of it, a lone
    // frame is as likely to be a false sync code, so others have to follow it.
    let mut one_frame = Vec::new();
    append_frames(&mut one_frame, 1);
    assert!(read(&one_frame).is_some());

    let mut preceded_by_one_frame = vec![0u8; 1000];
    append_frames(&mut preceded_by_one_frame, 1);
    assert!(read(&preceded_by_one_frame).is_none());
}

#[test]
fn backward_search_reads_back_through_bytes_holding_no_frames() {
    // Far more bytes holding no frames lie between the target and the audio before it than a single
    // read of the search holds.
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 10);
    let audio_end = bytes.len();
    bytes.resize(audio_end + 10_000, 0);
    let find_boundary = |lower_bound| {
        Reader::<FrameHeader>::find_frame_boundary_at_or_before(
            &mut ReadonlyBytesCursor::new(&bytes),
            bytes.len() - 1,
            lower_bound,
            bytes.len(),
        )
        .unwrap()
    };

    // The last two frames lack the run of frames after them that would rule out a false sync code.
    assert_eq!(find_boundary(0), Some(7 * FRAME_BYTE_SIZE));

    // The search goes no further back than its lower bound.
    assert_eq!(find_boundary(audio_end), None);
}

#[test]
fn demuxer_reads_the_frames_that_resume_after_damage() {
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
    for index in 0..100 {
        let timestamp = reader.get_next_sample_for_track().unwrap().presentation_timestamp();
        assert_eq!(timestamp, Duration::from_time_units(index as i64 * 1152, 1, 44100));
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

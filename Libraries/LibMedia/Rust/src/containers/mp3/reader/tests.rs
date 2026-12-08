/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::media_stream::MediaStream;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::test_support::read_test_file;

const FRAME_BYTE_SIZE: usize = 384;

// 128 kbps 48 kHz stereo Layer III frames, which each occupy 384 bytes.
fn append_frames(bytes: &mut Vec<u8>, count: usize) {
    for _ in 0..count {
        bytes.push(0xFF);
        bytes.push(0xFB);
        bytes.push(0x94);
        bytes.push(0x00);
        for _ in FrameHeader::SIZE..FRAME_BYTE_SIZE {
            bytes.push(0);
        }
    }
}

fn create_cursor(bytes: &[u8]) -> ReadonlyBytesCursor<'_> {
    ReadonlyBytesCursor::new(bytes)
}

fn read(bytes: &[u8]) -> Option<Reader> {
    Reader::from_stream(&mut create_cursor(bytes)).unwrap()
}

#[test]
fn reader_takes_an_exact_duration_from_a_stream_info_frame() {
    let data = read_test_file("buffered-ranges/tone.mp3");
    let reader = Reader::from_stream(&mut create_cursor(&data)).unwrap();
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
    let reader = Reader::from_stream(&mut create_cursor(&data)).unwrap();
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
fn frame_iterator_walks_every_frame_of_a_stream() {
    let data = read_test_file("bbb_without_stream_info.mp3");
    let mut cursor = create_cursor(&data);
    let mut iterator = FrameIterator::new(&mut cursor, 0, Resynchronize::No);

    let mut frame_count: usize = 0;
    let mut sample_count: u64 = 0;
    while let Some(frame) = iterator.next().unwrap() {
        frame_count += 1;
        sample_count += u64::from(frame.header.sample_count);
    }

    assert_eq!(frame_count, 385);
    assert_eq!(sample_count, 443520);
    assert_eq!(iterator.position(), data.len());
}

#[test]
fn frame_iterator_stops_where_a_frame_header_can_no_longer_be_read() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 3);

    // Residence of the rest of a frame is the concern of whoever walks it, so the header of the
    // third frame is all that has to be missing for the walk to end.
    let truncated = &bytes[..2 * FRAME_BYTE_SIZE + 2];
    let mut cursor = create_cursor(truncated);
    let mut iterator = FrameIterator::new(&mut cursor, 0, Resynchronize::No);
    assert!(iterator.next().unwrap().is_some());
    assert!(iterator.next().unwrap().is_some());
    assert!(iterator.next().unwrap().is_none());
    assert_eq!(iterator.position(), 2 * FRAME_BYTE_SIZE);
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
    let reader = Reader::from_stream(&mut *cursor).unwrap();
    assert!(reader.is_some());
    let reader = reader.unwrap();
    assert!(reader.duration_is_estimated());
    assert_eq!(reader.duration(), Duration::from_time_units(3 * 1152, 1, 48_000));
}

#[test]
fn reader_declines_a_stream_that_holds_no_frames() {
    let silence = vec![0u8; 1000];
    assert!(read(&silence).is_none());
}

#[test]
fn reader_searches_past_bytes_that_precede_the_audio() {
    // Sniffing has already identified the stream by the time a reader is made of it, so bytes that
    // a cut left ahead of the audio are searched past rather than taken as another format.
    let mut leading_zeroes = vec![0u8; 1000];
    append_frames(&mut leading_zeroes, 3);
    let mut reader = read(&leading_zeroes);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 1000);

    let mut leading_sync_codes = Vec::new();
    leading_sync_codes.resize(64, 0xFF);
    append_frames(&mut leading_sync_codes, 3);
    reader = read(&leading_sync_codes);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 64);
}

#[test]
fn reader_honors_the_size_an_identification_tag_declares() {
    let mut tagged = Vec::new();
    let tag_header: [u8; 10] = [b'I', b'D', b'3', 4, 0, 0, 0, 0, 15, 80];
    tagged.extend_from_slice(&tag_header);
    let tag_size: usize = (15 << 7) | 80;
    assert_eq!(tag_size, 2000);

    // Frames inside the tag would be found first if its declared size were ignored.
    let mut tag_contents = Vec::new();
    append_frames(&mut tag_contents, 5);
    tag_contents.resize(tag_size, 0);
    tagged.extend_from_slice(&tag_contents);
    append_frames(&mut tagged, 3);

    let reader = read(&tagged);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 2010);
}

#[test]
fn reader_takes_a_stream_that_a_frame_begins() {
    let mut one_frame = Vec::new();
    append_frames(&mut one_frame, 1);
    assert!(read(&one_frame).is_some());

    let silence = vec![0u8; 1000];
    assert!(read(&silence).is_none());
}

#[test]
fn reader_needs_a_run_of_frames_wherever_it_has_to_search_for_them() {
    // Where the audio belongs, one frame is proof enough. Found among the bytes ahead of it, a lone
    // frame is as likely to be a false sync code, so others have to follow it.
    let mut preceded_by_one_frame = vec![0u8; 1000];
    append_frames(&mut preceded_by_one_frame, 1);
    assert!(read(&preceded_by_one_frame).is_none());

    let mut preceded_by_several = vec![0u8; 1000];
    append_frames(&mut preceded_by_several, 3);
    assert!(read(&preceded_by_several).is_some());
}

#[test]
fn backward_search_reads_back_through_bytes_holding_no_frames() {
    // Far more bytes holding no frames lie between the target and the audio before it than a single
    // read of the search holds.
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 10);
    let audio_end = bytes.len();
    bytes.resize(audio_end + 10_000, 0);
    let target = bytes.len() - 1;

    // The last two frames lack the run of frames after them that would rule out a false sync code.
    let mut boundary =
        Reader::find_frame_boundary_at_or_before(&mut create_cursor(&bytes), target, 0, bytes.len()).unwrap();
    assert_eq!(boundary.unwrap_or(0), 7 * FRAME_BYTE_SIZE);

    // The search goes no further back than its lower bound.
    boundary =
        Reader::find_frame_boundary_at_or_before(&mut create_cursor(&bytes), target, audio_end, bytes.len()).unwrap();
    assert!(boundary.is_none());
}

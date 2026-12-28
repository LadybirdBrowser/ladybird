/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::containers::adts::frame_header::FrameHeader;
use crate::containers::audio_frames::FrameHeader as _;
use crate::readonly_bytes_cursor::ReadonlyBytesCursor;
use crate::test_support::read_test_file;

const FRAME_BYTE_SIZE: usize = 256;

// 44100 Hz stereo AAC-LC frames carrying no CRC and one block each.
fn append_frames_of_size(bytes: &mut Vec<u8>, count: usize, frame_byte_size: usize) {
    for _ in 0..count {
        bytes.push(0xFF);
        bytes.push(0xF1);
        bytes.push(0x50);
        bytes.push((0x80 | ((frame_byte_size >> 11) & 3)) as u8);
        bytes.push(((frame_byte_size >> 3) & 0xFF) as u8);
        bytes.push((((frame_byte_size & 7) << 5) | 0x1F) as u8);
        bytes.push(0xFC);
        for _ in FrameHeader::SIZE..frame_byte_size {
            bytes.push(0);
        }
    }
}

fn append_frames(bytes: &mut Vec<u8>, count: usize) {
    append_frames_of_size(bytes, count, FRAME_BYTE_SIZE);
}

fn create_cursor(bytes: &[u8]) -> ReadonlyBytesCursor<'_> {
    ReadonlyBytesCursor::new(bytes)
}

fn read(bytes: &[u8]) -> Option<Reader<FrameHeader>> {
    Reader::<FrameHeader>::from_stream(&mut create_cursor(bytes)).unwrap()
}

#[test]
fn reader_describes_the_stream_its_first_frame_announces() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 8);

    let reader = read(&bytes);
    assert!(reader.is_some());
    let reader = reader.unwrap();
    assert_eq!(reader.first_audio_frame_position(), 0);
    assert_eq!(reader.frame_header().sample_rate, 44100);
    assert_eq!(reader.frame_header().channel_count, 2);
    assert_eq!(reader.frame_header().audio_object_type, 2);
    assert_eq!(usize::from(reader.frame_header().frame_byte_size), FRAME_BYTE_SIZE);
}

#[test]
fn reader_estimates_a_duration_from_the_bitrate_at_the_front_of_a_stream() {
    // Every frame is the same size, so extrapolating from the front describes the whole stream.
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 200);

    let reader = read(&bytes);
    assert!(reader.is_some());
    assert_eq!(
        reader.unwrap().duration(),
        Duration::from_time_units(200 * 1024, 1, 44100)
    );
}

#[test]
fn frame_iterator_walks_every_frame_of_a_stream() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 12);

    let mut cursor = create_cursor(&bytes);
    let mut iterator = FrameIterator::<FrameHeader, _>::new(&mut cursor, 0, Resynchronize::No);

    let mut frame_count: usize = 0;
    let mut expected_position: usize = 0;
    while let Some(frame) = iterator.next().unwrap() {
        assert_eq!(frame.position, expected_position);
        expected_position += FRAME_BYTE_SIZE;
        frame_count += 1;
    }
    assert_eq!(frame_count, 12);
}

#[test]
fn frame_iterator_reads_the_audio_without_the_framing_around_it() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 2);

    let mut cursor = create_cursor(&bytes);
    let mut iterator = FrameIterator::<FrameHeader, _>::new(&mut cursor, 0, Resynchronize::No);
    let frame = iterator.read_next_frame().unwrap();
    assert!(frame.is_some());

    // The header frames the audio rather than describing it, and a decoder configured from the
    // record the header implies expects the access unit alone.
    assert_eq!(frame.unwrap().data.len(), FRAME_BYTE_SIZE - FrameHeader::SIZE);
}

#[test]
fn frame_iterator_resumes_at_the_frames_that_follow_damage() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 2);
    bytes.resize(bytes.len() + 500, 0);
    append_frames(&mut bytes, 3);

    let mut cursor = create_cursor(&bytes);
    let mut iterator = FrameIterator::<FrameHeader, _>::new(&mut cursor, 0, Resynchronize::Yes);

    let mut frame_count: usize = 0;
    while iterator.next().unwrap().is_some() {
        frame_count += 1;
    }
    assert_eq!(frame_count, 5);
}

#[test]
fn frame_iterator_stops_where_a_frame_header_can_no_longer_be_read() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 3);
    bytes.truncate(bytes.len() - (FRAME_BYTE_SIZE - 2));

    let mut cursor = create_cursor(&bytes);
    let mut iterator = FrameIterator::<FrameHeader, _>::new(&mut cursor, 0, Resynchronize::No);

    let mut frame_count: usize = 0;
    while iterator.next().unwrap().is_some() {
        frame_count += 1;
    }
    assert_eq!(frame_count, 2);
}

#[test]
fn frame_iterator_reports_a_frame_whose_audio_has_not_all_arrived() {
    // A header states how far its frame reaches, so the frame is known before the audio behind it
    // has been read. What counts that frame towards a timeline is the byte range holding all of it.
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 2);
    bytes.truncate(bytes.len() - 4);

    let mut cursor = create_cursor(&bytes);
    let mut iterator = FrameIterator::<FrameHeader, _>::new(&mut cursor, 0, Resynchronize::No);
    assert!(iterator.next().unwrap().is_some());

    let truncated_frame_position = iterator.position();
    let truncated = iterator.next().unwrap();
    assert!(truncated.is_some());
    assert_eq!(usize::from(truncated.unwrap().header.frame_byte_size), FRAME_BYTE_SIZE);

    // Its data cannot be read in full, so reading it leaves the iterator at the frame.
    let mut data_cursor = create_cursor(&bytes);
    let mut data_iterator =
        FrameIterator::<FrameHeader, _>::new(&mut data_cursor, truncated_frame_position, Resynchronize::No);
    assert!(data_iterator.read_next_frame().is_err());
    assert_eq!(data_iterator.position(), truncated_frame_position);
}

#[test]
fn reader_searches_past_bytes_that_precede_the_audio() {
    let mut bytes = vec![0u8; 1000];
    append_frames(&mut bytes, 8);

    let reader = read(&bytes);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 1000);
}

#[test]
fn reader_skips_an_identification_tag_that_precedes_the_audio() {
    let mut bytes = Vec::new();
    // An ID3v2 tag of 100 bytes, whose size is stored as four seven-bit groups.
    for byte in [b'I', b'D', b'3', 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 100] {
        bytes.push(byte);
    }
    bytes.resize(110, 0);
    append_frames(&mut bytes, 8);

    let reader = read(&bytes);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 110);
}

#[test]
fn reader_needs_a_run_of_frames_wherever_it_has_to_search_for_them() {
    // A sync code with nothing behind it is not where the audio begins.
    let mut bytes = vec![0u8; 1000];
    bytes[500] = 0xFF;
    bytes[501] = 0xF1;
    bytes[502] = 0x50;
    bytes[503] = 0x80;
    bytes[504] = 0x20;
    bytes[505] = 0x1F;
    bytes[506] = 0xFC;
    append_frames(&mut bytes, 8);

    let reader = read(&bytes);
    assert!(reader.is_some());
    assert_eq!(reader.unwrap().first_audio_frame_position(), 1000);
}

#[test]
fn reader_declines_a_stream_that_holds_no_frames() {
    let bytes = vec![0u8; 4096];
    assert!(read(&bytes).is_none());
}

#[test]
fn backward_search_reads_back_through_bytes_holding_no_frames() {
    let mut bytes = Vec::new();
    append_frames(&mut bytes, 8);
    let audio_end = bytes.len();
    bytes.resize(bytes.len() + 2000, 0);

    let mut cursor = create_cursor(&bytes);
    let boundary =
        Reader::<FrameHeader>::find_frame_boundary_at_or_before(&mut cursor, bytes.len() - 1, 0, bytes.len()).unwrap();
    assert!(boundary.is_some());

    // The last frame that a run of frames reaches, not the bytes trailing them.
    assert_eq!(boundary.unwrap(), audio_end - FRAME_BYTE_SIZE * 3);
}

#[test]
fn reader_reads_a_stream_that_an_encoder_produced() {
    let data = read_test_file("bbb.adts");
    let reader = Reader::<FrameHeader>::from_stream(&mut create_cursor(&data)).unwrap();
    assert!(reader.is_some());
    let reader = reader.unwrap();
    assert_eq!(reader.first_audio_frame_position(), 0);
    assert_eq!(reader.frame_header().sample_rate, 44100);
    assert_eq!(reader.frame_header().channel_count, 2);

    let mut cursor = create_cursor(&data);
    let mut iterator =
        FrameIterator::<FrameHeader, _>::new(&mut cursor, reader.first_audio_frame_position(), Resynchronize::No);
    let mut frame_count: usize = 0;
    let mut sample_count: u64 = 0;
    let mut byte_count: usize = 0;
    while let Some(frame) = iterator.next().unwrap() {
        frame_count += 1;
        sample_count += u64::from(frame.header.sample_count);
        byte_count += usize::from(frame.header.frame_byte_size);
    }

    // The walk reaches every frame and accounts for every byte of the file.
    assert_eq!(frame_count, 219);
    assert_eq!(byte_count, data.len());

    let walked_duration = Duration::from_time_units(sample_count as i64, 1, 44100);
    assert_eq!(walked_duration, Duration::from_time_units(219 * 1024, 1, 44100));

    // The clip opens quietly, so the frames at its front are smaller than those behind them and the
    // estimate taken from them runs long. Nothing read from the front of a stream avoids that.
    let estimate = reader.duration();
    assert!(estimate > walked_duration);
    assert!(estimate < walked_duration + Duration::from_milliseconds(600));
}

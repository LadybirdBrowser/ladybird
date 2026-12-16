/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::ISOBMFFByteStreamParser;
use crate::media_source_extensions::byte_stream_parser::{ByteStreamParser, SegmentType};
use crate::tests::read_counting_cursor::ReadCountingCursor;
use crate::tests::{hexadecimal, read_test_file};
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::media_source_extensions::byte_stream_formats::isobmff_byte_stream_supports_codec;
use libmedia_rust::media_source_extensions::source_buffer_processor::AppendState;
use libmedia_rust::media_stream::MediaStreamCursor;
use libmedia_rust::readonly_bytes_cursor::ReadonlyBytesCursor;

#[derive(Debug, PartialEq)]
struct ParsedFrame {
    track_number: u64,
    presentation_timestamp: Duration,
    decode_timestamp: Duration,
    duration: Duration,
    is_keyframe: bool,
    data: Vec<u8>,
    new_codec_configuration: Option<Vec<u8>>,
}

#[derive(Default)]
struct AppendResults {
    initialization_segment_count: usize,
    completed_media_segment_count: usize,
    frames: Vec<ParsedFrame>,
    unconsumed_byte_count: usize,
    error: Option<DecoderError>,
}

// Appends the data in chunks of the size given, running the segment parser loop as SourceBufferProcessor does.
fn append_in_chunks(data: &[u8], chunk_size: usize) -> AppendResults {
    let mut parser = ISOBMFFByteStreamParser::new();
    let mut results = AppendResults::default();
    let mut append_state = AppendState::WaitingForSegment;
    let mut input_buffer: Vec<u8> = Vec::new();

    'appends: for chunk in data.chunks(chunk_size) {
        input_buffer.extend_from_slice(chunk);
        let mut cursor = ReadonlyBytesCursor::new(&input_buffer);
        loop {
            if cursor.position() >= cursor.blocking_size() {
                break;
            }
            if let Err(error) = parser.skip_ignored_bytes(&mut cursor) {
                if error.category() == DecoderErrorCategory::EndOfStream {
                    break;
                }
                results.error = Some(error);
                break 'appends;
            }
            if append_state == AppendState::WaitingForSegment {
                match parser.sniff_segment_type(&mut cursor) {
                    Ok(SegmentType::InitializationSegment) => append_state = AppendState::ParsingInitSegment,
                    Ok(SegmentType::MediaSegment) => append_state = AppendState::ParsingMediaSegment,
                    Ok(SegmentType::Incomplete) => break,
                    Ok(SegmentType::Unknown) => panic!("Unknown segment type"),
                    Err(error) => {
                        results.error = Some(error);
                        break 'appends;
                    }
                }
                continue;
            }
            if append_state == AppendState::ParsingInitSegment {
                if let Err(error) = parser.parse_initialization_segment(&mut cursor) {
                    if error.category() == DecoderErrorCategory::EndOfStream {
                        break;
                    }
                    results.error = Some(error);
                    break 'appends;
                }
                results.initialization_segment_count += 1;
                append_state = AppendState::WaitingForSegment;
                continue;
            }
            let result = match parser.parse_media_segment(&mut cursor) {
                Ok(result) => result,
                Err(error) => {
                    results.error = Some(error);
                    break 'appends;
                }
            };
            for frame in result.coded_frames {
                results.frames.push(ParsedFrame {
                    track_number: frame.track_number,
                    presentation_timestamp: frame.coded_frame.presentation_timestamp(),
                    decode_timestamp: frame.coded_frame.decode_timestamp(),
                    duration: frame.coded_frame.duration(),
                    is_keyframe: frame.coded_frame.is_keyframe(),
                    data: frame.coded_frame.data().to_vec(),
                    new_codec_configuration: frame.coded_frame.new_codec_configuration().map(<[u8]>::to_vec),
                });
            }
            if !result.completed_segment {
                break;
            }
            results.completed_media_segment_count += 1;
            append_state = AppendState::WaitingForSegment;
        }
        let consumed_byte_count = cursor.position();
        input_buffer.drain(..consumed_byte_count);
    }
    results.unconsumed_byte_count = input_buffer.len();
    results
}

#[test]
fn fragmented_file_is_parsed_the_same_whichever_way_its_appends_are_split() {
    let data = read_test_file("./buffered-ranges/late_start_fragmented.mp4");
    let whole = append_in_chunks(&data, data.len());
    assert!(whole.error.is_none());
    assert_eq!(whole.initialization_segment_count, 1);
    assert_eq!(whole.completed_media_segment_count, 2);
    assert_eq!(whole.unconsumed_byte_count, 0);
    assert_eq!(whole.frames.len(), 48);

    let first = &whole.frames[0];
    assert_eq!(first.track_number, 1);
    assert_eq!(first.presentation_timestamp, Duration::from_nanoseconds(10_000_000_000));
    assert_eq!(first.decode_timestamp, Duration::from_nanoseconds(10_000_000_000));
    assert_eq!(first.duration, Duration::from_nanoseconds(41_666_667));
    assert!(first.is_keyframe);
    assert_eq!(first.data.len(), 1330);
    assert_eq!(
        hexadecimal(first.new_codec_configuration.as_ref().unwrap()),
        "0164000affe100176764000aacb423fcf8088000000300800000180789135001000468ef0fcbfdf8f800"
    );
    assert!(whole.frames[1].new_codec_configuration.is_none());
    assert!(whole.frames[24].is_keyframe);
    assert_eq!(
        whole.frames[24].presentation_timestamp,
        Duration::from_nanoseconds(11_000_000_000)
    );
    assert_eq!(whole.frames[24].data.len(), 819);
    assert_eq!(
        whole.frames[47].presentation_timestamp,
        Duration::from_nanoseconds(11_958_333_333)
    );

    for chunk_size in [1, 7, 4096] {
        let split = append_in_chunks(&data, chunk_size);
        assert!(split.error.is_none());
        assert_eq!(split.initialization_segment_count, 1);
        assert_eq!(split.completed_media_segment_count, 2);
        assert_eq!(split.unconsumed_byte_count, 0);
        assert_eq!(split.frames, whole.frames);
    }
}

#[test]
fn sniffing_a_partial_box_header_needs_more_data_and_consumes_nothing() {
    let data = read_test_file("./buffered-ranges/late_start_fragmented.mp4");
    let mut parser = ISOBMFFByteStreamParser::new();
    let partial_header = &data[..7];
    let mut cursor = ReadonlyBytesCursor::new(partial_header);
    assert_eq!(parser.sniff_segment_type(&mut cursor).unwrap(), SegmentType::Incomplete);
    assert_eq!(cursor.position(), 0);

    let mut cursor = ReadonlyBytesCursor::new(&data);
    assert_eq!(
        parser.sniff_segment_type(&mut cursor).unwrap(),
        SegmentType::InitializationSegment
    );
    assert_eq!(cursor.position(), 0);
}

#[test]
fn a_partial_initialization_segment_needs_more_data_and_consumes_nothing() {
    let data = read_test_file("./buffered-ranges/late_start_fragmented.mp4");
    let mut parser = ISOBMFFByteStreamParser::new();
    // The File Type box and the start of the Movie box.
    let mut cursor = ReadonlyBytesCursor::new(&data[..100]);
    let error = parser.parse_initialization_segment(&mut cursor).unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
    assert_eq!(cursor.position(), 0);
    assert!(parser.video_tracks().is_empty());
}

#[test]
fn a_movie_with_samples_is_not_an_initialization_segment() {
    let data = read_test_file("./avc.mp4");
    let mut parser = ISOBMFFByteStreamParser::new();
    let mut cursor = ReadonlyBytesCursor::new(&data);
    assert_eq!(
        parser.sniff_segment_type(&mut cursor).unwrap(),
        SegmentType::InitializationSegment
    );
    let error = parser.parse_initialization_segment(&mut cursor).unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
    assert_eq!(cursor.position(), 0);
}

#[test]
fn codecs_are_supported_as_the_byte_stream_format_allows() {
    assert!(isobmff_byte_stream_supports_codec("avc1.64001e", CodecID::H264));
    assert!(isobmff_byte_stream_supports_codec("vp09.00.10.08", CodecID::VP9));
    assert!(!isobmff_byte_stream_supports_codec("vp9", CodecID::VP9));
    assert!(!isobmff_byte_stream_supports_codec("vp8", CodecID::VP8));
    assert!(isobmff_byte_stream_supports_codec("mp4a.6B", CodecID::MP3));
    assert!(!isobmff_byte_stream_supports_codec("mp3", CodecID::MP3));
    assert!(!isobmff_byte_stream_supports_codec("vorbis", CodecID::Vorbis));
}

// The File Type and Movie boxes of late_start_fragmented.mp4, and where the Movie box starts.
fn late_start_fragmented_initialization_segment() -> (Vec<u8>, usize) {
    let data = read_test_file("./buffered-ranges/late_start_fragmented.mp4");
    let box_size_at = |position: usize| u32::from_be_bytes(data[position..position + 4].try_into().unwrap()) as usize;
    let movie_position = box_size_at(0);
    assert_eq!(&data[movie_position + 4..movie_position + 8], b"moov");
    let movie_end = movie_position + box_size_at(movie_position);
    (data[..movie_end].to_vec(), movie_position)
}

#[test]
fn a_movie_box_is_not_parsed_until_it_is_buffered_to_its_declared_end() {
    let (mut data, movie_position) = late_start_fragmented_initialization_segment();
    let declared_movie_size = data.len() - movie_position + 1_000_000;
    data[movie_position..movie_position + 4].copy_from_slice(&(declared_movie_size as u32).to_be_bytes());

    let movie_content_position = movie_position + 8;
    for buffered_size in (movie_content_position..=data.len()).step_by(16) {
        let mut parser = ISOBMFFByteStreamParser::new();
        let mut cursor = ReadCountingCursor::new(&data[..buffered_size]);
        let error = parser.parse_initialization_segment(&mut cursor).unwrap_err();
        assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);
        assert_eq!(cursor.position(), 0);
        assert!(cursor.bytes_read <= movie_content_position);
    }
}

#[test]
fn a_corrupt_movie_box_is_an_error_once_it_is_buffered_to_its_declared_end() {
    let (mut data, _) = late_start_fragmented_initialization_segment();
    let movie_header_position = data.windows(4).position(|window| window == b"mvhd").unwrap();
    // An unsupported Movie Header box version.
    data[movie_header_position + 4] = 2;

    let mut parser = ISOBMFFByteStreamParser::new();
    let mut cursor = ReadonlyBytesCursor::new(&data[..data.len() - 1]);
    let error = parser.parse_initialization_segment(&mut cursor).unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::EndOfStream);

    let mut cursor = ReadonlyBytesCursor::new(&data);
    let error = parser.parse_initialization_segment(&mut cursor).unwrap_err();
    assert_eq!(error.category(), DecoderErrorCategory::Corrupted);
    assert_eq!(cursor.position(), 0);
}

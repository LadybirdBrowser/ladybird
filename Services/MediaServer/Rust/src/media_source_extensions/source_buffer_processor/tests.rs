/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::decoders::registry::tests::install_test_decoders;
use crate::media_source_extensions::webm_byte_stream_parser::WebMByteStreamParser;
use crate::media_source_extensions::webm_byte_stream_parser::tests::{
    append_cluster, append_cluster_of_blocks, simple_block_element_at, timecode_element,
    vp9_in_webm_initialization_segment_without_a_default_duration,
};
use std::cell::Cell;
use std::rc::Rc;

const VIDEO_TRACK_NUMBER: u64 = 1;

fn webm_source_buffer_processor() -> (SourceBufferProcessor, Rc<Cell<usize>>) {
    let mut processor = SourceBufferProcessor::new();
    let append_error_count = Rc::new(Cell::new(0));
    processor.set_duration_change_callback(Some(Box::new(|_| {})));
    processor.set_first_initialization_segment_callback(Some(Box::new(|_| {})));
    processor.set_append_error_callback(Some(Box::new({
        let append_error_count = append_error_count.clone();
        move || append_error_count.set(append_error_count.get() + 1)
    })));
    processor.set_coded_frame_processing_done_callback(Some(Box::new(|_| {})));
    processor.set_append_done_callback(Some(Box::new(|| {})));
    processor.run(Command::SetParser(commands::SetParser {
        parser: Box::new(WebMByteStreamParser::new()),
    }));
    (processor, append_error_count)
}

fn append(processor: &mut SourceBufferProcessor, data: Vec<u8>) {
    processor.run(Command::BufferAppend(commands::BufferAppend { data }));
}

// The latest presentation timestamp of the buffered video frames, if any are buffered.
fn highest_buffered_video_presentation_timestamp(processor: &SourceBufferProcessor) -> Option<Duration> {
    let track_buffer = &processor.track_buffers[&VIDEO_TRACK_NUMBER];
    let demuxer = track_buffer.demuxer();
    if demuxer.total_bytes(track_buffer.track()) == 0 {
        return None;
    }
    Some(demuxer.highest_presentation_timestamp(track_buffer.track()))
}

#[test]
fn audio_append_window_trims_both_ends_after_the_timestamp_offset() {
    use libmedia_rust::demuxer::DemuxerSeekOptions;

    let _decoders = install_test_decoders();
    let (mut processor, append_error_count) = webm_source_buffer_processor();
    let mut data = vp9_in_webm_initialization_segment_without_a_default_duration();
    append_cluster_of_blocks(&mut data, 0, &[(2, 0), (1, 0)]);
    let start = Duration::from_seconds(1);
    // The Opus packet starts 6.5 ms before the cluster timestamp.
    processor.timestamp_offset = start + Duration::from_nanoseconds(6_500_000);
    processor.append_window_start = start + Duration::from_milliseconds(2);
    processor.append_window_end = start + Duration::from_milliseconds(9);
    append(&mut processor, data);

    assert_eq!(append_error_count.get(), 0);
    let buffer = &processor.track_buffers[&2];
    let demuxer = buffer.demuxer();
    demuxer.set_reached_end_of_stream();
    demuxer
        .seek_to_most_recent_keyframe(buffer.track(), processor.append_window_start, DemuxerSeekOptions::None)
        .unwrap();
    let frame = demuxer.get_next_sample_for_track(buffer.track()).unwrap();
    assert_eq!(frame.presentation_timestamp(), start);
    assert_eq!(frame.duration(), Duration::from_milliseconds(10));
    assert_eq!(frame.presented_start_timestamp(), processor.append_window_start);
    assert_eq!(frame.presented_end_timestamp(), processor.append_window_end);
    assert_eq!(frame.presented_duration(), Duration::from_milliseconds(7));
}

#[test]
fn the_last_frame_of_a_cluster_keeps_the_timestamp_offset_it_was_appended_with() {
    let _decoders = install_test_decoders();
    let (mut processor, append_error_count) = webm_source_buffer_processor();
    let mut data = vp9_in_webm_initialization_segment_without_a_default_duration();
    append_cluster_of_blocks(&mut data, 0, &[(2, 0), (1, 0)]);
    append(&mut processor, data);
    assert_eq!(
        highest_buffered_video_presentation_timestamp(&processor),
        Some(Duration::zero())
    );

    processor.run(Command::SetTimestampOffset(commands::SetTimestampOffset {
        timestamp_offset: Duration::from_seconds(10),
    }));
    let mut data = Vec::new();
    append_cluster_of_blocks(&mut data, 33, &[(2, 0), (1, 0)]);
    append(&mut processor, data);

    assert_eq!(append_error_count.get(), 0);
    assert_eq!(
        highest_buffered_video_presentation_timestamp(&processor),
        Some(Duration::from_milliseconds(10_033))
    );
}

#[test]
fn a_keyframe_before_a_new_initialization_segment_leaves_it_needing_a_random_access_point() {
    let _decoders = install_test_decoders();
    let (mut processor, append_error_count) = webm_source_buffer_processor();
    let initialization_segment = vp9_in_webm_initialization_segment_without_a_default_duration();
    let mut data = initialization_segment.clone();
    append_cluster_of_blocks(&mut data, 0, &[(2, 0), (1, 0)]);
    append(&mut processor, data);

    let mut data = initialization_segment;
    let mut contents = timecode_element(33);
    contents.extend(simple_block_element_at(2, 0));
    let mut video_block = simple_block_element_at(1, 0);
    // Clear the keyframe flag.
    video_block[5] = 0;
    contents.extend(video_block);
    append_cluster(&mut data, contents.len() as u64, &contents);
    append(&mut processor, data);

    assert_eq!(append_error_count.get(), 0);
    assert_eq!(
        highest_buffered_video_presentation_timestamp(&processor),
        Some(Duration::zero())
    );
}

#[test]
fn sequence_mode_keeps_a_keyframe_that_waits_for_the_next_block_of_its_track() {
    let _decoders = install_test_decoders();
    let (mut processor, append_error_count) = webm_source_buffer_processor();
    processor.run(Command::SetMode(commands::SetMode {
        mode: AppendMode::Sequence,
    }));
    let mut data = vp9_in_webm_initialization_segment_without_a_default_duration();
    let mut contents = timecode_element(0);
    contents.extend(simple_block_element_at(1, 0));
    contents.extend(simple_block_element_at(2, 10));
    contents.extend(simple_block_element_at(2, 20));
    let mut video_block = simple_block_element_at(1, 40);
    // Clear the keyframe flag.
    video_block[5] = 0;
    contents.extend(video_block);
    append_cluster(&mut data, contents.len() as u64, &contents);
    append(&mut processor, data);

    assert_eq!(append_error_count.get(), 0);
    assert_eq!(
        highest_buffered_video_presentation_timestamp(&processor),
        Some(Duration::from_milliseconds(40))
    );
}

#[test]
fn a_block_waiting_for_the_next_block_of_its_track_is_discarded_by_a_reset() {
    let _decoders = install_test_decoders();
    let (mut processor, append_error_count) = webm_source_buffer_processor();
    let mut data = vp9_in_webm_initialization_segment_without_a_default_duration();
    append_cluster_of_blocks(&mut data, 0, &[(2, 0), (1, 0), (2, 10)]);
    // End the data before the timestamp of the cluster's last block.
    data.truncate(data.len() - 7);
    append(&mut processor, data);
    assert_eq!(highest_buffered_video_presentation_timestamp(&processor), None);

    processor.run(Command::CodedFrameRemoval(commands::CodedFrameRemoval {
        start: Duration::zero(),
        end: Duration::max(),
    }));
    processor.run(Command::ResetParserState(commands::ResetParserState));

    assert_eq!(append_error_count.get(), 0);
    assert_eq!(highest_buffered_video_presentation_timestamp(&processor), None);
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub use libmedia_rust::test_support::streams::*;

use ak::time::Duration;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::containers::matroska::block_frame_reader::BlockFrameReader;
use libmedia_rust::containers::matroska::document::{TrackEntry, TrackType as TrackEntryType};
use libmedia_rust::containers::matroska::reader::Reader as MatroskaReader;
use libmedia_rust::containers::matroska::streamer::Streamer;
use libmedia_rust::decoder_error::DecoderErrorCategory;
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

    let mut cursor = stream.create_cursor();
    let mut iterator = matroska_reader
        .create_sample_iterator(Some(video_track_entry.track_number()))
        .unwrap();
    let mut frame_count: usize = 0;
    let mut decoder = create_decoder(&video_track_entry);

    let mut frame_reader = BlockFrameReader::new(video_track_entry.into(), iterator.timestamp_precision());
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
        for coded_frame in frame_reader
            .read_frames(&mut Streamer::new(&mut *cursor), &block)
            .unwrap()
        {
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

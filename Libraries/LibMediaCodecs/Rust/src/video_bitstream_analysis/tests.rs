/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::streams::{create_demuxer, load_test_file};
use ak::time::Duration;
use libmedia_rust::frame_flags::FrameFlags;
use libmedia_rust::track_type::TrackType;

#[test]
fn a_decoder_that_restricts_to_the_base_layer_is_given_a_restricted_copy_of_frames_that_need_it() {
    let stream = load_test_file("./hevc_alpha_ramp_premultiplied.mp4");
    let demuxer = create_demuxer(&stream);
    let track = demuxer.get_preferred_track_for_type(TrackType::Video).unwrap().unwrap();
    let mut reader = demuxer.create_context_for_track(&track).unwrap();
    let first_sample = reader.get_next_sample_for_track().unwrap();
    let configuration = first_sample.new_codec_configuration().unwrap();

    let mut unrestricted = VideoBitstreamAnalysis::new(CodecID::H265, configuration, false).unwrap();
    assert!(unrestricted.analyze(&first_sample).unwrap().restricted_frame.is_none());

    let mut restricted = VideoBitstreamAnalysis::new(CodecID::H265, configuration, true).unwrap();
    let analyzed_frame = restricted.analyze(&first_sample).unwrap();
    assert!(analyzed_frame.restricted_frame.is_some());
    // The alpha type is read from the frame either way.
    assert_eq!(
        analyzed_frame.bitstream_metadata,
        unrestricted.analyze(&first_sample).unwrap().bitstream_metadata
    );

    let second_sample = reader.get_next_sample_for_track().unwrap();
    assert!(restricted.analyze(&second_sample).unwrap().restricted_frame.is_none());
}

#[test]
fn a_flush_forgets_the_high_dynamic_range_metadata_of_earlier_frames() {
    #[rustfmt::skip]
    let metadata_obus: [u8; 8] = [
        0x2a, 0x06, // metadata
        0x01, 0x03, 0xed, 0x01, 0x3b, // HDR_CLL: 1005 and 315
        0x80, // trailing bits
    ];
    let temporal_delimiter: [u8; 2] = [0x12, 0x00];
    let coded_frame = |data: &[u8], milliseconds: i64| {
        let timestamp = Duration::from_milliseconds(milliseconds);
        CodedFrame::new(
            CodecID::AV1,
            timestamp,
            timestamp,
            Duration::from_milliseconds(33),
            FrameFlags::Keyframe,
            data.into(),
            None,
        )
    };
    let content_light_level_of = |analysis: &mut VideoBitstreamAnalysis, frame: &CodedFrame| {
        analysis
            .analyze(frame)
            .unwrap()
            .bitstream_metadata
            .high_dynamic_range_metadata
            .content_light_level_information
    };

    let mut analysis = VideoBitstreamAnalysis::new(CodecID::AV1, &[], false).unwrap();
    assert!(content_light_level_of(&mut analysis, &coded_frame(&metadata_obus, 0)).is_some());
    assert!(content_light_level_of(&mut analysis, &coded_frame(&temporal_delimiter, 33)).is_some());

    analysis.forget_stream();
    assert!(content_light_level_of(&mut analysis, &coded_frame(&temporal_delimiter, 0)).is_none());
}

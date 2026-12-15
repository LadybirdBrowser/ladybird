/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codecs::h265::tests::{
    HEVC_PICTURE_PARAMETER_SET, HEVC_SEQUENCE_PARAMETER_SET, HEVC_VIDEO_PARAMETER_SET, hevc_configuration_record_from,
};
use crate::frame_flags::FrameFlags;
use ak::time::Duration;

#[test]
fn av1_configuration_obus_give_the_content_light_levels_to_frames_without_their_own() {
    #[rustfmt::skip]
    let configuration: [u8; 12] = [
        0x81, 0x08, 0x0c, 0x00, // av1C: version 1, main profile, level 4.0, 8-bit 4:2:0
        0x2a, 0x06, // metadata
        0x01, 0x03, 0xed, 0x01, 0x3b, // HDR_CLL: 1005 and 315
        0x80, // trailing bits
    ];
    let mut tracker = VideoBitstreamMetadataTracker::new(CodecID::AV1, &configuration);

    let timestamp = Duration::zero();
    let frame = CodedFrame::new(
        CodecID::AV1,
        timestamp,
        timestamp,
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        Box::new([0x12, 0x00]),
        None,
    );
    let metadata = tracker.apply_coded_frame(&frame);
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1005);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }
}

// Length-prefixed H.265 NAL units: content light level SEIs, slices of IDR, trailing and CRA pictures, and an end of
// sequence.
const H265_CONTENT_LIGHT_LEVEL_SEI: [u8; 13] = [
    0x00, 0x00, 0x00, 0x09, 0x4e, 0x01, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80,
];
const H265_UNKNOWN_PEAK_CONTENT_LIGHT_LEVEL_SEI: [u8; 14] = [
    0x00, 0x00, 0x00, 0x0a, 0x4e, 0x01, 0x90, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x80,
];
const H265_IDR_SLICE: [u8; 7] = [0x00, 0x00, 0x00, 0x03, 0x26, 0x01, 0xaf];
const H265_TRAILING_SLICE: [u8; 7] = [0x00, 0x00, 0x00, 0x03, 0x02, 0x01, 0xaf];
const H265_CLEAN_RANDOM_ACCESS_SLICE: [u8; 7] = [0x00, 0x00, 0x00, 0x03, 0x2a, 0x01, 0xaf];
const H265_END_OF_SEQUENCE: [u8; 6] = [0x00, 0x00, 0x00, 0x02, 0x48, 0x01];

fn length_prefixed_h265_tracker() -> VideoBitstreamMetadataTracker {
    let configuration = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    VideoBitstreamMetadataTracker::new(CodecID::H265, &configuration)
}

fn h265_coded_frame(nal_units: &[&[u8]], milliseconds: i64) -> CodedFrame {
    let data: Vec<u8> = nal_units.concat();
    let timestamp = Duration::from_milliseconds(milliseconds);
    CodedFrame::new(
        CodecID::H265,
        timestamp,
        timestamp,
        Duration::from_milliseconds(33),
        FrameFlags::Keyframe,
        data.into_boxed_slice(),
        None,
    )
}

#[test]
fn h265_static_metadata_ends_with_its_coded_video_sequence() {
    let mut tracker = length_prefixed_h265_tracker();
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_CONTENT_LIGHT_LEVEL_SEI, &H265_IDR_SLICE], 0))
            .content_light_level_information
            .is_some()
    );
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_TRAILING_SLICE], 33))
            .content_light_level_information
            .is_some()
    );
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_IDR_SLICE], 67))
            .content_light_level_information
            .is_none()
    );
}

#[test]
fn h265_static_metadata_ends_at_an_end_of_sequence() {
    let mut tracker = length_prefixed_h265_tracker();
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_CONTENT_LIGHT_LEVEL_SEI, &H265_IDR_SLICE], 0))
            .content_light_level_information
            .is_some()
    );
    // A CRA picture alone may be in the middle of a coded video sequence.
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_CLEAN_RANDOM_ACCESS_SLICE], 33))
            .content_light_level_information
            .is_some()
    );
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_TRAILING_SLICE, &H265_END_OF_SEQUENCE], 67))
            .content_light_level_information
            .is_some()
    );
    assert!(
        tracker
            .apply_coded_frame(&h265_coded_frame(&[&H265_CLEAN_RANDOM_ACCESS_SLICE], 100))
            .content_light_level_information
            .is_none()
    );
}

const H265_PREMULTIPLIED_ALPHA_SEI: [u8; 13] = [
    0x00, 0x00, 0x00, 0x09, 0x4e, 0x01, 0xa5, 0x04, 0x10, 0x00, 0x7f, 0x90, 0x80,
];
const H265_STRAIGHT_ALPHA_SEI: [u8; 13] = [
    0x00, 0x00, 0x00, 0x09, 0x4e, 0x01, 0xa5, 0x04, 0x00, 0x00, 0x7f, 0x90, 0x80,
];

#[test]
fn h265_frames_say_what_alpha_type_holds_from_them_onward() {
    let mut tracker = length_prefixed_h265_tracker();
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_PREMULTIPLIED_ALPHA_SEI, &H265_IDR_SLICE], 0));
    assert_eq!(tracker.alpha_type_declared_by_frame(), Some(AlphaType::Premultiplied));
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_TRAILING_SLICE], 33));
    assert!(tracker.alpha_type_declared_by_frame().is_none());
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_STRAIGHT_ALPHA_SEI, &H265_TRAILING_SLICE], 67));
    assert_eq!(tracker.alpha_type_declared_by_frame(), Some(AlphaType::Unpremultiplied));

    // A frame that starts a coded video sequence ends what the sequence before it said.
    tracker.apply_coded_frame(&h265_coded_frame(
        &[&H265_PREMULTIPLIED_ALPHA_SEI, &H265_TRAILING_SLICE],
        100,
    ));
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_IDR_SLICE], 133));
    assert_eq!(
        tracker.alpha_type_declared_by_frame(),
        Some(tracker.alpha_type_of_configuration())
    );
}

#[test]
fn h265_frame_that_brings_a_configuration_says_what_alpha_type_the_configuration_has() {
    let mut tracker = length_prefixed_h265_tracker();
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_PREMULTIPLIED_ALPHA_SEI, &H265_IDR_SLICE], 0));

    let configuration = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    let mut frame = h265_coded_frame(&[&H265_TRAILING_SLICE], 33);
    frame.set_new_codec_configuration(configuration.into_boxed_slice());
    tracker.apply_coded_frame(&frame);
    assert_eq!(tracker.alpha_type_declared_by_frame(), Some(AlphaType::Unpremultiplied));

    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_TRAILING_SLICE], 67));
    assert!(tracker.alpha_type_declared_by_frame().is_none());
}

#[test]
fn h265_content_light_level_message_replaces_the_previous_one() {
    let mut tracker = length_prefixed_h265_tracker();
    tracker.apply_coded_frame(&h265_coded_frame(&[&H265_CONTENT_LIGHT_LEVEL_SEI, &H265_IDR_SLICE], 0));
    let metadata = tracker.apply_coded_frame(&h265_coded_frame(
        &[&H265_UNKNOWN_PEAK_CONTENT_LIGHT_LEVEL_SEI, &H265_IDR_SLICE],
        33,
    ));
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 0);
        assert_eq!(information.maximum_frame_average_light_level, 200);
    }
}

#[test]
fn h265_frames_without_a_configuration_record_are_read_in_the_format_of_annex_b() {
    let mut annex_b_sei = H265_CONTENT_LIGHT_LEVEL_SEI;
    annex_b_sei[3] = 1;
    let mut annex_b_slice = H265_IDR_SLICE;
    annex_b_slice[3] = 1;
    let mut tracker = VideoBitstreamMetadataTracker::new(CodecID::H265, &[]);
    let metadata = tracker.apply_coded_frame(&h265_coded_frame(&[&annex_b_sei, &annex_b_slice], 0));
    assert!(metadata.content_light_level_information.is_some());
}

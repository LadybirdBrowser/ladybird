/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codecs::h264::tests::{AVC_640X360_SEQUENCE_PARAMETER_SET, AVC_1918X1080_SEQUENCE_PARAMETER_SET};
use crate::codecs::h265::tests::{
    HEVC_CROPPED_SEQUENCE_PARAMETER_SET, HEVC_PICTURE_PARAMETER_SET, HEVC_SEQUENCE_PARAMETER_SET,
    HEVC_VIDEO_PARAMETER_SET, hevc_configuration_record_from,
};

// The pictures are the size given by the SPS that the slices' PPS refers to, not by whichever SPS came first.
#[test]
fn h264_picture_size_is_that_of_the_sequence_parameter_set_its_slices_use() {
    // pic_parameter_set_id 0 and seq_parameter_set_id 0, and an IDR slice of the first macroblock of an I slice with
    // pic_parameter_set_id 0.
    let picture_parameter_set: [u8; 4] = [0x68, 0xce, 0x38, 0x80];
    let idr_slice: [u8; 4] = [0x65, 0x88, 0x84, 0x00];
    let start_code: [u8; 4] = [0x00, 0x00, 0x00, 0x01];
    let mut keyframe: Vec<u8> = Vec::new();
    // Both sets are SPS 0, so the second one replaces the first.
    for nal_unit in [
        &AVC_640X360_SEQUENCE_PARAMETER_SET[..],
        &AVC_1918X1080_SEQUENCE_PARAMETER_SET[..],
        &picture_parameter_set[..],
        &idr_slice[..],
    ] {
        keyframe.extend_from_slice(&start_code);
        keyframe.extend_from_slice(nal_unit);
    }
    assert_eq!(h264::picture_parameter_set_id_of_slice(&idr_slice), Some(0));

    let mut tracker =
        StreamFormatTracker::create(&ParsedCodec::new(CodecID::H264), &[], NALUnitFraming::AnnexB).unwrap();
    assert_eq!(tracker.picture_size(), None);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(1918, 1080)));
}

// The pictures are the size, within its conformance window, of the SPS that the slices' PPS refers to.
#[test]
fn h265_picture_size_is_that_of_the_sequence_parameter_set_its_slices_use() {
    // An IDR slice segment that starts a picture, with slice_pic_parameter_set_id 0.
    let idr_slice: [u8; 3] = [0x26, 0x01, 0xa0];
    assert_eq!(h265::picture_parameter_set_id_of_slice(&idr_slice), Some(0));

    let frame_of = |nal_units: &[&[u8]]| {
        let mut frame: Vec<u8> = Vec::new();
        for nal_unit in nal_units {
            frame.extend_from_slice(&[0, 0, 0, nal_unit.len() as u8]);
            frame.extend_from_slice(nal_unit);
        }
        frame
    };

    let configuration = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    let mut tracker = StreamFormatTracker::create(
        &ParsedCodec::new(CodecID::H265),
        &configuration,
        NALUnitFraming::LengthPrefixed,
    )
    .unwrap();
    assert_eq!(tracker.picture_size(), None);
    let keyframe = frame_of(&[&idr_slice]);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(640, 360)));

    // The cropped set is also SPS 0, so it replaces the first.
    let cropped_keyframe = frame_of(&[&HEVC_CROPPED_SEQUENCE_PARAMETER_SET, &idr_slice]);
    assert!(tracker.apply_frame_data(&cropped_keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(632, 356)));
}

#[test]
fn vp8_picture_size_is_that_of_the_last_keyframe() {
    // A keyframe's tag, start code, and 14-bit width and height of 320 by 240.
    let keyframe: [u8; 10] = [0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    // An interframe's tag has its lowest bit set, and has no size.
    let interframe: [u8; 10] = [0x11, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

    let mut tracker =
        StreamFormatTracker::create(&ParsedCodec::new(CodecID::VP8), &[], NALUnitFraming::LengthPrefixed).unwrap();
    assert_eq!(tracker.picture_size(), None);
    assert!(tracker.apply_frame_data(&keyframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(320, 240)));
    assert!(!tracker.apply_frame_data(&interframe).unwrap());
    assert_eq!(tracker.picture_size(), Some(IntSize::new(320, 240)));

    // VP8 has the record of VP9, with its profile and the 8-bit 4:2:0 format that VP8 always has.
    let record = tracker.configuration_record().unwrap();
    let parameters = vp9::parse_configuration_record(&record).unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.bit_depth, 8);
    assert_eq!(parameters.color_parameters.subsampling, Subsampling::yuv420());
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;

#[test]
fn av1_configuration_record_matches_its_codec_string() {
    // A record whose configuration OBUs hold a sequence header describing BT.709.
    let record: [u8; 21] = [
        0x81, 0x08, 0x0c, 0x00, 0x0a, 0x0f, 0x00, 0x00, 0x00, 0x43, 0xfc, 0x1d, 0xfc, 0x10, 0xdd, 0xc2, 0x79, 0x90,
        0x10, 0x10, 0x10,
    ];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("av01.0.08M.08.0.110.01.01.01.0");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().av1_parameters().unwrap());
}

#[test]
fn av1_configuration_record_reads_a_reduced_still_picture_sequence_header() {
    // The same record, but with a reduced still picture header describing BT.2020 PQ.
    let record: [u8; 17] = [
        0x81, 0x08, 0x0c, 0x00, 0x0a, 0x0b, 0x0a, 0x3f, 0xc1, 0xdf, 0xc1, 0x0d, 0xfb, 0x21, 0x22, 0x01, 0x20,
    ];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(
        parameters.optional_fields.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        parameters.optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
    assert_eq!(
        parameters.optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::BT2020NonConstantLuminance
    );
    assert_eq!(
        parameters.optional_fields.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Studio
    );
}

#[test]
fn av1_configuration_record_without_configuration_obus_reports_unspecified_color() {
    let record: [u8; 4] = [0x81, 0x08, 0x0c, 0x00];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.level, 8);
    assert_eq!(parameters.bit_depth, 8);
    assert!(parameters.optional_fields.subsampling == Subsampling::yuv420());
    assert_eq!(
        parameters.optional_fields.cicp.color_primaries(),
        ColorPrimaries::Unspecified
    );
    assert_eq!(
        parameters.optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
    assert_eq!(
        parameters.optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );
}

#[test]
fn av1_sequence_header_without_a_color_description_reports_unspecified_color() {
    // The same sequence header, but with color_description_present_flag cleared.
    let record: [u8; 14] = [
        0x81, 0x08, 0x0c, 0x00, 0x0a, 0x08, 0x0a, 0x3f, 0xc1, 0xdf, 0xc1, 0x0d, 0xfb, 0x00,
    ];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());
    let parameters = parameters.unwrap();
    assert_eq!(
        parameters.optional_fields.cicp.color_primaries(),
        ColorPrimaries::Unspecified
    );
    assert_eq!(
        parameters.optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
    assert_eq!(
        parameters.optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );
}

#[test]
fn av1_configuration_record_rejects_invalid_wrapper() {
    let record: [u8; 4] = [0x81, 0x08, 0x0c, 0x00];

    let mut missing_marker = record;
    missing_marker[0] = 0x01;
    assert!(parse_configuration_record(&missing_marker).is_none());

    let mut unsupported_version = record;
    unsupported_version[0] = 0x82;
    assert!(parse_configuration_record(&unsupported_version).is_none());

    assert!(parse_configuration_record(&record[..3]).is_none());
}

#[test]
fn av1_sequence_header_reads_a_keyframe_format() {
    // The head of av1_in_webm.webm's keyframe: a temporal delimiter, then the sequence header OBU.
    let keyframe: [u8; 17] = [
        0x12, 0x00, 0x0a, 0x0c, 0x02, 0x00, 0x00, 0x25, 0x66, 0x35, 0x5e, 0xf8, 0xd5, 0xf3, 0x00, 0x80, 0x32,
    ];

    let sequence_header = parse_sequence_header(&keyframe);
    assert!(sequence_header.is_some());
    let sequence_header = sequence_header.unwrap();
    assert_eq!(sequence_header.max_frame_size, IntSize::new(854, 480));
    assert_eq!(sequence_header.parameters.profile, 0);
    assert_eq!(sequence_header.parameters.level, 4);
    assert_eq!(sequence_header.parameters.tier as u8, Tier::Main as u8);
    assert_eq!(sequence_header.parameters.bit_depth, 8);
    assert!(sequence_header.parameters.optional_fields.subsampling.x());
    assert!(sequence_header.parameters.optional_fields.subsampling.y());
    assert!(!sequence_header.parameters.optional_fields.monochrome);
}

#[test]
fn av1_sequence_header_is_absent_from_frames_that_carry_none() {
    // A temporal delimiter followed by a frame OBU, which is every coded frame but the first of a sequence.
    let inter_frame: [u8; 6] = [0x12, 0x00, 0x32, 0x02, 0x10, 0x00];
    assert!(parse_sequence_header(&inter_frame).is_none());
}

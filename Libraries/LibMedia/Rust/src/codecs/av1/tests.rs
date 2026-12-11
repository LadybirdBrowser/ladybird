/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::test_support::{assert_approximate, assert_approximate_with_error};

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

#[test]
fn av1_metadata_obus_give_the_mastering_display_and_content_light_levels() {
    #[rustfmt::skip]
    let obus: [u8; 38] = [
        0x12, 0x00, // a temporal delimiter, which is skipped
        0x2a, 0x06, // metadata
        0x01, 0x03, 0xed, 0x01, 0x3b, // HDR_CLL: 1005 and 315
        0x80, // trailing bits
        0x2a, 0x1a, // metadata
        0x02, // HDR_MDCV
        0xb5, 0x40, 0x4a, 0xc0, // red (46400, 19136)
        0x2b, 0x85, 0xcc, 0x08, // green (11141, 52232)
        0x21, 0x8a, 0x0b, 0xc7, // blue (8586, 3015)
        0x50, 0x0d, 0x54, 0x39, // white point (20493, 21561)
        0x00, 0x03, 0xe8, 0x00, // 1000 cd/m² in 24.8
        0x00, 0x00, 0x00, 0x52, // 82 / 2^14 cd/m² in 18.14
        0x80, // trailing bits
    ];

    let metadata = high_dynamic_range_metadata_of_obus(&obus);
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1005);
        assert_eq!(information.maximum_frame_average_light_level, 315);
    }

    assert!(metadata.mastering_display_color_volume.is_some());
    if let Some(volume) = metadata.mastering_display_color_volume {
        assert_approximate(volume.red.x, 46400.0 / 65536.0);
        assert_approximate(volume.red.y, 19136.0 / 65536.0);
        assert_approximate(volume.green.x, 11141.0 / 65536.0);
        assert_approximate(volume.green.y, 52232.0 / 65536.0);
        assert_approximate(volume.blue.x, 8586.0 / 65536.0);
        assert_approximate(volume.blue.y, 3015.0 / 65536.0);
        assert_approximate(volume.white_point.x, 20493.0 / 65536.0);
        assert_approximate(volume.white_point.y, 21561.0 / 65536.0);
        assert_approximate(volume.maximum_luminance, 1000.0);
        assert_approximate(volume.minimum_luminance, 82.0 / 16384.0);
    }
}

#[test]
fn av1_metadata_obu_running_into_its_trailing_bits_is_ignored() {
    // An HDR_CLL missing its last byte, which the trailing bits would otherwise complete.
    let obus: [u8; 7] = [0x2a, 0x05, 0x01, 0x03, 0xed, 0x01, 0x80];
    assert!(
        high_dynamic_range_metadata_of_obus(&obus)
            .content_light_level_information
            .is_none()
    );
}

#[test]
fn av1_obus_after_a_malformed_one_are_not_read() {
    #[rustfmt::skip]
    let obus: [u8; 11] = [
        0x2a, 0x10, 0x01, // metadata claiming more payload than there is
        0x2a, 0x06, 0x01, 0x03, 0xed, 0x01, 0x3b, 0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_obus(&obus);
    assert!(metadata.content_light_level_information.is_none());
}

#[test]
fn av1_metadata_obu_gives_the_hdr10_plus_scene_peak() {
    #[rustfmt::skip]
    let obus: [u8; 29] = [
        0x2a, 0x1b, // metadata
        0x04, // ITUT_T35
        0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x0a, 0x1c, 0x0e, 0x39, 0x02,
        0x14, 0x01, 0x0a, 0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
        0x80, // trailing bits
    ];

    let metadata = high_dynamic_range_metadata_of_obus(&obus);
    assert!(metadata.maximum_scene_luminance.is_some());
    if let Some(luminance) = metadata.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 364.1, 0.01);
    }
}

#[test]
fn av1_metadata_obu_gives_the_dolby_vision_scene_peak() {
    // An ITU-T T.35 metadata OBU holding an EMDF-wrapped RPU with a level 1 maximum of 2081.
    #[rustfmt::skip]
    let obus: [u8; 155] = [
        0x2a, 0x98, 0x01, 0x04, 0xb5, 0x00, 0x3b, 0x00, 0x00, 0x08, 0x00, 0x37, 0xcd, 0x08, 0x31, 0x00,
        0x80, 0x90, 0x84, 0x06, 0x13, 0x6c, 0x1b, 0xc0, 0x0f, 0xfe, 0x00, 0x7f, 0xf0, 0x03, 0xff, 0xf4,
        0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0xa0, 0x00, 0x00, 0x10, 0x00, 0x00, 0x0d, 0x00, 0x00, 0x00,
        0x80, 0x00, 0x00, 0x68, 0x95, 0x98, 0x00, 0x00, 0xd7, 0xa8, 0x95, 0x9b, 0xe7, 0xf3, 0xac, 0x70,
        0x95, 0x99, 0x13, 0x28, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00, 0x20, 0x00,
        0x00, 0x00, 0x70, 0xd8, 0x89, 0x0c, 0x06, 0x18, 0x29, 0x78, 0xc2, 0x38, 0x14, 0x50, 0x00, 0x00,
        0x06, 0x98, 0xf9, 0x6b, 0xff, 0xfc, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x01,
        0xf7, 0x38, 0x05, 0x44, 0x01, 0x80, 0x50, 0x43, 0x04, 0x30, 0x43, 0x04, 0x30, 0x43, 0x04, 0x2f,
        0xff, 0x06, 0x01, 0x00, 0xc8, 0x21, 0x33, 0x30, 0x12, 0x0c, 0x07, 0xd0, 0x00, 0x02, 0x00, 0x00,
        0x00, 0x00, 0x03, 0x14, 0xde, 0x09, 0xe8, 0x00, 0x20, 0x00, 0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_obus(&obus);
    assert!(metadata.maximum_scene_luminance.is_some());
    if let Some(luminance) = metadata.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 100.1, 0.5);
    }
}

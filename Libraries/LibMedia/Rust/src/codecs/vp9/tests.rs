/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::codecs::av1;

#[test]
fn vp9_configuration_record_matches_its_codec_string() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("vp09.02.31.10.01.09.16.09.00");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().vp9_parameters().unwrap());
}

#[test]
fn vp9_configuration_record_rejects_invalid_records() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    assert!(parse_configuration_record(&record[..7]).is_none());

    // The record carries no initialization data for VP9.
    let mut with_initialization_data = record;
    with_initialization_data[7] = 4;
    assert!(parse_configuration_record(&with_initialization_data).is_none());
}

#[test]
fn vp9_configuration_record_rejects_impossible_color_configurations() {
    let record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 9, 16, 9, 0, 0];

    // Profile 2 cannot be 8-bit.
    let mut mismatched_bit_depth = record;
    mismatched_bit_depth[2] = (8 << 4) | (1 << 1);
    assert!(parse_configuration_record(&mismatched_bit_depth).is_none());

    // Reserved chroma subsampling values have no mapping.
    let mut reserved_subsampling = record;
    reserved_subsampling[2] = (10 << 4) | (5 << 1);
    assert!(parse_configuration_record(&reserved_subsampling).is_none());

    // Identity matrix coefficients require 4:4:4.
    let mut identity_matrix = record;
    identity_matrix[5] = 0;
    assert!(parse_configuration_record(&identity_matrix).is_none());
}

#[test]
fn vp9_chroma_subsampling_field_has_a_value_for_each_layout_but_4_4_0() {
    for layout in [Subsampling::yuv420(), Subsampling::yuv422(), Subsampling::yuv444()] {
        let value = chroma_subsampling_of(layout);
        assert!(value.is_some());
        if let Some(value) = value {
            assert!(subsampling_of(value) == layout);
        }
    }
    assert!(chroma_subsampling_of(Subsampling::yuv422()) == Some(ChromaSubsampling::Subsampled422));
    assert!(subsampling_of(ChromaSubsampling::Vertical420) == Subsampling::yuv420());
    assert!(chroma_subsampling_of(Subsampling::new(false, true)).is_none());
}

#[test]
fn vp9_frame_header_reads_a_keyframe_format() {
    // The head of vp9_in_webm.webm's keyframe, whose color space field is unknown.
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];

    let header = parse_frame_header(&keyframe);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.size, IntSize::new(854, 480));
    assert_eq!(header.profile, 0);
    assert_eq!(header.bit_depth, 8);
    assert!(header.color_parameters.subsampling.x());
    assert!(header.color_parameters.subsampling.y());
    assert_eq!(
        header.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );

    // VP9 can express neither primaries nor transfer characteristics, so the container supplies them.
    assert_eq!(
        header.color_parameters.cicp.color_primaries(),
        ColorPrimaries::Unspecified
    );
    assert_eq!(
        header.color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
}

#[test]
fn vp9_frame_header_reads_a_stated_matrix() {
    // The head of big_buck_bunny_5s.webm's keyframe, which states BT.709.
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x40, 0x27, 0xf0, 0x16, 0x76, 0x00, 0x38, 0x24, 0x1c, 0x19, 0x72, 0x10,
    ];

    let header = parse_frame_header(&keyframe);
    assert!(header.is_some());
    let header = header.unwrap();
    assert_eq!(header.size, IntSize::new(640, 360));
    assert_eq!(
        header.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::BT709
    );
}

#[test]
fn vp9_frame_header_reads_the_last_frame_of_a_superframe() {
    const FIRST: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];
    const SECOND: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x40, 0x27, 0xf0, 0x16, 0x76, 0x00, 0x38, 0x24, 0x1c, 0x19, 0x72, 0x10,
    ];

    // Two frames behind an index of one size byte each, so the format is the second frame's.
    let mut superframe = Vec::new();
    superframe.extend_from_slice(&FIRST);
    superframe.extend_from_slice(&SECOND);
    let marker: u8 = 0xc0 | 0x1;
    superframe.push(marker);
    superframe.push(FIRST.len() as u8);
    superframe.push(SECOND.len() as u8);
    superframe.push(marker);

    let header = parse_frame_header(&superframe);
    assert!(header.is_some());
    assert_eq!(header.unwrap().size, IntSize::new(640, 360));
}

#[test]
fn vp9_coded_frames_say_whether_they_start_with_a_keyframe() {
    let keyframe: [u8; 16] = [
        0x82, 0x49, 0x83, 0x42, 0x00, 0x35, 0x50, 0x1d, 0xf6, 0x12, 0x38, 0x24, 0x1c, 0x18, 0xb8, 0x10,
    ];
    let inter_frame: [u8; 4] = [0x86, 0x00, 0x00, 0x00];
    assert!(starts_with_keyframe(&keyframe));
    assert!(!starts_with_keyframe(&inter_frame));
    assert!(!starts_with_keyframe(&[]));

    // A keyframe ahead of an inter frame, behind an index of one size byte each.
    let mut superframe: Vec<u8> = Vec::new();
    superframe.extend_from_slice(&keyframe);
    superframe.extend_from_slice(&inter_frame);
    let marker: u8 = 0xc0 | 0x1;
    superframe.push(marker);
    superframe.push(keyframe.len() as u8);
    superframe.push(inter_frame.len() as u8);
    superframe.push(marker);
    assert!(starts_with_keyframe(&superframe));
}

#[test]
fn vp9_frame_header_rejects_frames_that_describe_no_format() {
    // An inter frame takes its size from a reference rather than coding one.
    let inter_frame: [u8; 4] = [0x86, 0x00, 0x00, 0x00];
    assert!(parse_frame_header(&inter_frame).is_none());

    // A frame that only redisplays a reference. The sync code and trailing bytes are valid so that only the
    // show_existing_frame flag can reject it.
    let show_existing: [u8; 12] = [0x88, 0x49, 0x83, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert!(parse_frame_header(&show_existing).is_none());

    // Anything whose frame marker is not 2 is not a VP9 frame at all.
    let not_vp9: [u8; 4] = [0x42, 0x49, 0x83, 0x42];
    assert!(parse_frame_header(&not_vp9).is_none());
}

#[test]
fn vp9_and_av1_configuration_records_hold_the_parameters_they_were_built_from() {
    let vp9_parameters = Parameters {
        profile: 2,
        level: Some(0),
        bit_depth: 10,
        color_parameters: ColorParameters {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT2020,
                TransferCharacteristics::SMPTE2084,
                MatrixCoefficients::BT2020NonConstantLuminance,
                VideoFullRangeFlag::Studio,
            ),
        },
    };
    assert!(parse_configuration_record(&configuration_record(&vp9_parameters)) == Some(vp9_parameters));

    let av1_parameters = av1::parse_configuration_record(&[0x81, 0x08, 0x4c, 0x00]).unwrap();
    assert!(av1::parse_configuration_record(&av1::configuration_record(&av1_parameters)) == Some(av1_parameters));
}

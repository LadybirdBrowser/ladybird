/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::codecs::h265::tests::expect_h26x_mastering_display_color_volume;
use crate::color::coding_independent_code_points::{MatrixCoefficients, VideoFullRangeFlag};

#[test]
fn h264_configuration_record_matches_its_codec_string() {
    let record: [u8; 4] = [1, 0x64, 0x00, 0x1f];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("avc1.64001F");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().h264_parameters().unwrap());
}

#[test]
fn h264_configuration_record_rejects_invalid_wrapper() {
    let record: [u8; 4] = [1, 0x64, 0x00, 0x1f];

    let mut unsupported_version = record;
    unsupported_version[0] = 0;
    assert!(parse_configuration_record(&unsupported_version).is_none());
    assert!(parse_configuration_record(&record[..3]).is_none());
}

// The parameter sets of a 854x480 Constrained Baseline stream from x264.
#[rustfmt::skip]
const H264_SEQUENCE_PARAMETER_SET: [u8; 29] = [0x67, 0x42, 0xc0, 0x1f, 0xd9, 0x00, 0xd8, 0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x0f, 0x18, 0x32, 0x48];
const H264_PICTURE_PARAMETER_SET: [u8; 4] = [0x68, 0xcb, 0x8c, 0xb2];

#[test]
fn h264_configuration_record_is_made_from_stored_parameter_sets() {
    let mut store = ParameterSetStore::new();
    assert!(store.apply_nal_unit(&H264_SEQUENCE_PARAMETER_SET).unwrap());
    // A PPS is needed too.
    assert!(configuration_record_from_parameter_sets(&store).is_none());
    assert!(store.apply_nal_unit(&H264_PICTURE_PARAMETER_SET).unwrap());

    let record = configuration_record_from_parameter_sets(&store);
    assert!(record.is_some());
    let record = record.unwrap();
    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());
    let codec = parse_codec_parameters_string("avc1.42C01F");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().h264_parameters().unwrap());

    let sets = parse_parameter_sets_from_configuration_record(&record);
    assert!(sets.is_some());
    let sets = sets.unwrap();
    assert_eq!(sets.nal_unit_length_size, 4);
    assert_eq!(sets.sequence.len(), 1);
    assert_eq!(sets.picture.len(), 1);
    assert!(sets.sequence[0] == H264_SEQUENCE_PARAMETER_SET);
    assert!(sets.picture[0] == H264_PICTURE_PARAMETER_SET);
}

#[test]
fn h264_parameter_store_preserves_ids_and_replaces_sequence_definitions() {
    let mut store = ParameterSetStore::new();
    assert!(store.sequence_parameter_sets().is_empty());
    assert!(store.sequence_parameter_set(31).is_none());
    assert!(store.sequence_parameter_set(255).is_none());

    // Insert out of ID order and exceed inline capacity. All three SPSs infer a depth of five.
    let mut sps31: [u8; 10] = [0x67, 0x42, 0x00, 0x1e, 0x04, 0x17, 0x03, 0x60, 0xf6, 0x40];
    let sps0: [u8; 8] = [0x67, 0x42, 0x00, 0x1e, 0xdc, 0x0d, 0x83, 0xd9];
    let sps1: [u8; 9] = [0x67, 0x42, 0x00, 0x1e, 0x57, 0x03, 0x60, 0xf6, 0x40];
    assert!(store.apply_nal_unit(&sps31).unwrap());
    assert!(store.apply_nal_unit(&sps0).unwrap());
    assert!(store.apply_nal_unit(&sps1).unwrap());
    assert_eq!(store.sequence_parameter_sets().len(), 3);
    for id in [31u8, 0, 1] {
        let set = store.sequence_parameter_set(id).unwrap();
        assert_eq!(set.parameters.seq_parameter_set_id, id);
        assert_eq!(set.parameters.max_num_reorder_frames, 5);
    }
    assert!(store.sequence_parameter_set(2).is_none());

    sps31[3] = 31; // Level 3.1 raises the inferred depth to eleven.
    assert!(store.apply_nal_unit(&sps31).unwrap());
    assert!(!store.apply_nal_unit(&sps31).unwrap());
    assert_eq!(store.sequence_parameter_sets().len(), 3);
    assert_eq!(
        store
            .sequence_parameter_set(31)
            .unwrap()
            .parameters
            .max_num_reorder_frames,
        11
    );
    assert_eq!(
        store
            .sequence_parameter_set(0)
            .unwrap()
            .parameters
            .max_num_reorder_frames,
        5
    );
    assert_eq!(store.sequence_parameter_set(31).unwrap().nal_unit, sps31);
    sps31[3] = 30;
    assert_eq!(store.sequence_parameter_set(31).unwrap().nal_unit[3], 31); // Owned bytes.

    assert!(store.apply_nal_unit(&sps31[..6]).is_err());
    assert_eq!(
        store
            .sequence_parameter_set(31)
            .unwrap()
            .parameters
            .max_num_reorder_frames,
        11
    );
    let slice: [u8; 2] = [0x65, 0x80];
    assert!(!store.apply_nal_unit(&slice).unwrap());
    assert!(store.apply_nal_unit(&[]).is_err());
    assert_eq!(store.sequence_parameter_sets().len(), 3);
}

#[test]
fn h264_parameter_store_supports_every_picture_id_through_vector_growth() {
    // Generate just the PPS prefix consumed by the parser: two ue(v) IDs (H.264, 7.3.2.2).
    let pps_prefix = |picture_id: u32, sequence_id: u32| {
        let mut nal_unit: [u8; 5] = [0x68, 0, 0, 0, 0];
        let mut bit_position: usize = 8;
        for value in [picture_id, sequence_id] {
            let code = value + 1;
            let mut width: usize = 0;
            let mut remaining = code;
            while remaining != 0 {
                width += 1;
                remaining >>= 1;
            }
            bit_position += width - 1;
            let mut bit = width;
            while bit > 0 {
                nal_unit[bit_position / 8] |= (((code >> (bit - 1)) & 1) << (7 - bit_position % 8)) as u8;
                bit -= 1;
                bit_position += 1;
            }
        }
        nal_unit
    };

    let mut store = ParameterSetStore::new();
    // Multiplication by an odd number permutes all 256 IDs, preventing index == ID from masking bugs.
    for index in 0usize..256 {
        let id = (index * 73) as u8;
        assert!(store.picture_parameter_set(id).is_none());
        let nal_unit = pps_prefix(u32::from(id), 31);
        assert!(store.apply_nal_unit(&nal_unit).unwrap());
    }
    assert_eq!(store.picture_parameter_sets().len(), 256);
    for id in 0usize..256 {
        let set = store.picture_parameter_set(id as u8).unwrap();
        assert_eq!(usize::from(set.parameters.pic_parameter_set_id), id);
        assert_eq!(set.parameters.seq_parameter_set_id, 31);
    }
    let replacement = pps_prefix(255, 0);
    assert!(store.apply_nal_unit(&replacement).unwrap());
    assert_eq!(store.picture_parameter_sets().len(), 256);
    assert_eq!(
        store
            .picture_parameter_set(255)
            .unwrap()
            .parameters
            .seq_parameter_set_id,
        0
    );
    assert_eq!(
        store
            .picture_parameter_set(254)
            .unwrap()
            .parameters
            .seq_parameter_set_id,
        31
    );
    let invalid = pps_prefix(255, 32);
    assert!(store.apply_nal_unit(&invalid).is_err());
    assert_eq!(
        store
            .picture_parameter_set(255)
            .unwrap()
            .parameters
            .seq_parameter_set_id,
        0
    );
}

#[rustfmt::skip]
const AVC_RGB_SEQUENCE_PARAMETER_SET: [u8; 29] = [
    0x67, 0xf4, 0x00, 0x0d, 0x91, 0x9b, 0x28, 0x28, 0x3f, 0x60, 0x2d, 0xc0, 0x80, 0x80, 0x10, 0x00,
    0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x42, 0x99, 0x60,
];

#[test]
fn h264_sequence_parameter_set_reads_its_chroma_format_and_colour_description() {
    let parameter_set = parse_sequence_parameter_set(&AVC_RGB_SEQUENCE_PARAMETER_SET);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.chroma_format_idc, 3);
    assert_eq!(parameter_set.bit_depth_luma, 8);
    assert_eq!(parameter_set.cicp.matrix_coefficients(), MatrixCoefficients::Identity);
    assert_eq!(parameter_set.cicp.video_full_range_flag(), VideoFullRangeFlag::Full);
}

// x264 sequence parameter sets for 4:2:0 streams cropped to sizes that are not whole macroblocks.
#[rustfmt::skip]
pub(crate) const AVC_640X360_SEQUENCE_PARAMETER_SET: [u8; 26] = [
    0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xa0, 0x2f, 0xf9, 0x70, 0x11, 0x00, 0x00, 0x03, 0x00,
    0x01, 0x00, 0x00, 0x03, 0x00, 0x32, 0x0f, 0x16, 0x2d, 0x96,
];
#[rustfmt::skip]
pub(crate) const AVC_1918X1080_SEQUENCE_PARAMETER_SET: [u8; 27] = [
    0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27, 0xa9, 0x70, 0x11, 0x00, 0x00, 0x03,
    0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x32, 0x0f, 0x18, 0x31, 0x96,
];

#[test]
fn h264_sequence_parameter_set_reads_its_cropped_size() {
    let check = |sequence_parameter_set: &[u8], width: u32, height: u32| {
        let parameter_set = parse_sequence_parameter_set(sequence_parameter_set);
        assert!(parameter_set.is_some());
        let Some(parameter_set) = parameter_set else {
            return;
        };
        assert_eq!(parameter_set.width, width);
        assert_eq!(parameter_set.height, height);
    };
    check(&AVC_640X360_SEQUENCE_PARAMETER_SET, 640, 360);
    check(&AVC_1918X1080_SEQUENCE_PARAMETER_SET, 1918, 1080);
}

#[test]
fn h264_configuration_supplies_both_sequence_and_picture_sets() {
    // One sequence parameter set of 30 bytes, then one picture parameter set of 6, then trailing bytes.
    #[rustfmt::skip]
    let record: [u8; 51] = [
        0x01, 0x64, 0x00, 0x1e, 0xff, 0xe1, 0x00, 0x1e, 0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xd8,
        0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03,
        0x00, 0x32, 0x0f, 0x16, 0x2d, 0x96, 0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd,
        0xf8, 0xf8, 0x00,
    ];

    let sets = parse_parameter_sets_from_configuration_record(&record);
    assert!(sets.is_some());
    let Some(sets) = sets else {
        return;
    };
    assert_eq!(sets.nal_unit_length_size, 4);
    assert_eq!(sets.sequence.len(), 1);
    assert_eq!(sets.picture.len(), 1);
    if sets.sequence.len() == 1 {
        assert_eq!(sets.sequence[0].len(), 30);
    }
    if sets.picture.len() == 1 {
        assert_eq!(sets.picture[0].len(), 6);
    }
}

#[test]
fn h264_configuration_rejects_a_three_byte_nal_unit_length_prefix() {
    let mut record: [u8; 10] = [1, 0x64, 0, 0x1e, 0xff, 0xe0, 1, 0, 1, 0x68];
    assert!(parse_parameter_sets_from_configuration_record(&record).is_some());

    // lengthSizeMinusOne of 2, which no configuration record may state.
    record[4] = 0xfe;
    assert!(parse_parameter_sets_from_configuration_record(&record).is_none());
}

#[test]
fn h264_representative_records_match_the_profiles_they_stand_in_for() {
    for profile_idc in [66u8, 77, 88, 100, 110, 122, 244, 44, 83, 86, 118, 128] {
        let profile = Parameters {
            profile_idc,
            constraint_set_flags: 0,
            level_idc: 0,
        }
        .profile();
        assert!(profile.is_some());
        let Some(profile) = profile else {
            continue;
        };
        let record = representative_configuration_record_for_profile(profile);
        assert!(!record.is_empty());
        if record.is_empty() {
            continue;
        }

        // The record has to describe the profile it is filed under, or it would answer for the wrong one.
        let parameters = parse_configuration_record(record);
        assert!(parameters.is_some());
        if let Some(parameters) = parameters {
            assert_eq!(parameters.profile_idc, profile_idc);
        }

        let sets = parse_parameter_sets_from_configuration_record(record);
        assert!(sets.is_some());
        let Some(sets) = sets else {
            continue;
        };
        assert_eq!(sets.sequence.len(), 1);
        assert_eq!(sets.picture.len(), 1);
        assert_eq!(sets.nal_unit_length_size, 4);

        // A stored set that will not parse cannot configure a decoder either.
        if sets.sequence.len() == 1 {
            assert!(parse_sequence_parameter_set(sets.sequence[0]).is_some());
        }
        if sets.picture.len() == 1 {
            assert!(parse_picture_parameter_set(sets.picture[0]).is_some());
        }
    }

    // Profiles no record exists for, and that state no conformance to one, are left unanswerable.
    for profile_idc in [0u8, 134, 135, 138, 139] {
        assert!(
            Parameters {
                profile_idc,
                constraint_set_flags: 0,
                level_idc: 0,
            }
            .profile()
            .is_none()
        );
    }
}

#[test]
fn h264_profiles_follow_the_constraints_a_stream_states_conformance_to() {
    const CONSTRAINT_SET0_FLAG: u8 = 0x80;
    const CONSTRAINT_SET1_FLAG: u8 = 0x40;
    const CONSTRAINT_SET2_FLAG: u8 = 0x20;

    let profile_of = |profile_idc: u8, constraint_set_flags: u8| {
        Parameters {
            profile_idc,
            constraint_set_flags,
            level_idc: 30,
        }
        .profile()
    };
    let expect_profile = |profile_idc: u8, constraint_set_flags: u8, expected: Profile| {
        let profile = profile_of(profile_idc, constraint_set_flags);
        assert!(profile.is_some());
        if let Some(profile) = profile {
            assert_eq!(profile as u8, expected as u8);
        }
    };

    // ITU-T H.264 (08/2024), 7.4.2.1.1: the Extended profile stating that it obeys the Baseline constraints, which
    // is what "avc1.58A01E" describes, needs only a Baseline decoder.
    expect_profile(88, CONSTRAINT_SET0_FLAG | CONSTRAINT_SET2_FLAG, Profile::Baseline);
    expect_profile(88, CONSTRAINT_SET1_FLAG, Profile::Main);

    // A.2.3: only an Extended decoder is required to accept streams flagged constraint_set2, so the flag never
    // narrows a named profile.
    expect_profile(88, CONSTRAINT_SET2_FLAG, Profile::Extended);
    expect_profile(100, CONSTRAINT_SET2_FLAG, Profile::High);
    expect_profile(77, CONSTRAINT_SET2_FLAG, Profile::Main);

    // The most constrained profile stated wins, even when the named one is known.
    expect_profile(100, CONSTRAINT_SET0_FLAG, Profile::Baseline);
    expect_profile(244, CONSTRAINT_SET1_FLAG, Profile::Main);
    expect_profile(128, CONSTRAINT_SET1_FLAG, Profile::Main);
    expect_profile(83, CONSTRAINT_SET0_FLAG, Profile::Baseline);
    expect_profile(100, 0, Profile::High);
}

#[test]
fn h264_canonical_parameters_resolve_back_to_their_profile() {
    for profile in [
        Profile::Baseline,
        Profile::Main,
        Profile::Extended,
        Profile::High,
        Profile::High10,
        Profile::High422,
        Profile::High444,
        Profile::CAVLC444Intra,
        Profile::ScalableBaseline,
        Profile::ScalableHigh,
        Profile::MultiviewHigh,
        Profile::StereoHigh,
    ] {
        let parameters = canonical_parameters_for_profile(profile);
        let resolved = parameters.profile();
        assert!(resolved.is_some());
        if let Some(resolved) = resolved {
            assert_eq!(resolved as u8, profile as u8);
        }
        assert!(!representative_configuration_record_for_profile(profile).is_empty());
    }
}

#[test]
fn h264_configuration_can_supply_only_picture_sets_or_no_sets() {
    let picture_only: [u8; 10] = [1, 0x64, 0, 0x1e, 0xff, 0xe0, 1, 0, 1, 0x68];
    let sets = parse_parameter_sets_from_configuration_record(&picture_only);
    assert!(sets.is_some());
    if let Some(sets) = sets {
        assert!(sets.sequence.is_empty());
        assert_eq!(sets.picture.len(), 1);
    }
    let no_sets: [u8; 7] = [1, 0x64, 0, 0x1e, 0xff, 0xe0, 0];
    let sets = parse_parameter_sets_from_configuration_record(&no_sets);
    assert!(sets.is_some());
    if let Some(sets) = sets {
        assert!(sets.sequence.is_empty());
        assert!(sets.picture.is_empty());
    }
}

#[test]
fn h264_sequence_parameter_set_returns_its_id_and_inferred_reorder_depth() {
    // SPS ID 31, Baseline profile, level 3.0, 54 by 30 macroblocks, no VUI.
    let mut nal_unit: [u8; 10] = [0x67, 0x42, 0x00, 0x1e, 0x04, 0x17, 0x03, 0x60, 0xf6, 0x40];
    let parameter_set = parse_sequence_parameter_set(&nal_unit);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.seq_parameter_set_id, 31);
    assert_eq!(parameter_set.max_num_reorder_frames, 5);

    let mut invalid_id = nal_unit;
    invalid_id[5] = 0x37; // seq_parameter_set_id = 32
    assert!(parse_sequence_parameter_set(&invalid_id).is_none());
    assert!(parse_sequence_parameter_set(&nal_unit[..5]).is_none());
    assert!(parse_sequence_parameter_set(&nal_unit[..0]).is_none());
    nal_unit[0] = 0x68; // PPS NAL unit type
    assert!(parse_sequence_parameter_set(&nal_unit).is_none());
    nal_unit[0] = 0xe7; // forbidden_zero_bit
    assert!(parse_sequence_parameter_set(&nal_unit).is_none());
}

#[test]
fn h264_sequence_parameter_set_reads_its_profile_chroma_format_and_bit_depth() {
    let expect_format = |nal_unit: &[u8], profile_idc: u8, chroma_format_idc: u8, bit_depth_luma: u8| {
        let parameter_set = parse_sequence_parameter_set(nal_unit);
        assert!(parameter_set.is_some());
        let Some(parameter_set) = parameter_set else {
            return;
        };
        assert_eq!(parameter_set.profile_idc, profile_idc);
        assert_eq!(parameter_set.chroma_format_idc, chroma_format_idc);
        assert_eq!(parameter_set.bit_depth_luma, bit_depth_luma);
    };

    // Baseline profile states no chroma format or bit depth, so they are inferred as 4:2:0 and 8-bit.
    let baseline: [u8; 10] = [0x67, 0x42, 0x00, 0x1e, 0x04, 0x17, 0x03, 0x60, 0xf6, 0x40];
    expect_format(&baseline, 66, 1, 8);

    // x264's sequence parameter sets for High, High 10, High 4:2:2 and High 4:4:4 Predictive streams.
    #[rustfmt::skip]
    let high: [u8; 27] = [
        0x67, 0x64, 0x00, 0x0d, 0xac, 0xd9, 0x41, 0x41, 0xfb, 0x01, 0x6a, 0x04, 0x04, 0x0a, 0x80, 0x00,
        0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x19, 0x07, 0x8a, 0x14, 0xcb,
    ];
    expect_format(&high, 100, 1, 8);
    #[rustfmt::skip]
    let high_10: [u8; 29] = [
        0x67, 0x6e, 0x00, 0x0d, 0xa6, 0xcd, 0x94, 0x14, 0x1f, 0xb0, 0x16, 0xa0, 0x40, 0x40, 0xa8, 0x00,
        0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0x90, 0x78, 0xa1, 0x4c, 0xb0,
    ];
    expect_format(&high_10, 110, 1, 10);
    #[rustfmt::skip]
    let high_422: [u8; 27] = [
        0x67, 0x7a, 0x00, 0x0d, 0xbc, 0xd9, 0x41, 0x41, 0xfb, 0x01, 0x6a, 0x04, 0x04, 0x0a, 0x80, 0x00,
        0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x19, 0x07, 0x8a, 0x14, 0xcb,
    ];
    expect_format(&high_422, 122, 2, 8);
    #[rustfmt::skip]
    let high_444: [u8; 29] = [
        0x67, 0xf4, 0x00, 0x0d, 0x91, 0x9b, 0x28, 0x28, 0x3f, 0x60, 0x2d, 0x40, 0x80, 0x81, 0x50, 0x00,
        0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x42, 0x99, 0x60,
    ];
    expect_format(&high_444, 244, 3, 8);
}

#[test]
fn h264_picture_parameter_set_returns_its_id_and_sequence_reference() {
    // PPS ID 255 referring to SPS ID 31, the upper bounds from H.264 (08/2024), 7.4.2.2.
    let mut nal_unit: [u8; 7] = [0x68, 0x00, 0x80, 0x02, 0x03, 0x8f, 0x20];
    let parameter_set = parse_picture_parameter_set(&nal_unit);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.pic_parameter_set_id, 255);
    assert_eq!(parameter_set.seq_parameter_set_id, 31);

    let mut invalid_id = nal_unit;
    invalid_id[3] = 0x82; // pic_parameter_set_id = 256
    assert!(parse_picture_parameter_set(&invalid_id).is_none());
    let mut invalid_reference = nal_unit;
    invalid_reference[4] = 0x13; // seq_parameter_set_id = 32
    assert!(parse_picture_parameter_set(&invalid_reference).is_none());
    assert!(parse_picture_parameter_set(&nal_unit[..4]).is_none());
    assert!(parse_picture_parameter_set(&nal_unit[..0]).is_none());
    nal_unit[0] = 0x67; // SPS NAL unit type
    assert!(parse_picture_parameter_set(&nal_unit).is_none());
    nal_unit[0] = 0xe8; // forbidden_zero_bit
    assert!(parse_picture_parameter_set(&nal_unit).is_none());
}

fn parsed_max_num_reorder_frames(nal_unit: &[u8]) -> Option<u8> {
    let parameter_set = parse_sequence_parameter_set(nal_unit)?;
    Some(parameter_set.max_num_reorder_frames)
}

#[test]
fn h264_max_num_reorder_frames_comes_from_the_bitstream_restriction() {
    // The High profile sequence parameter set from avc.mp4, which states two reorder frames. Its 0x000003
    // sequences are emulation prevention bytes, so the parse only lands correctly if they are dropped.
    #[rustfmt::skip]
    let nal_unit: [u8; 30] = [
        0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xd8, 0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61,
        0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x32, 0x0f, 0x16, 0x2d, 0x96,
    ];

    assert_eq!(parsed_max_num_reorder_frames(&nal_unit), Some(2));
}

#[test]
fn h264_max_num_reorder_frames_reads_a_main_profile_sequence_parameter_set() {
    // Main profile omits the chroma format and scaling matrix fields that High profile carries.
    #[rustfmt::skip]
    let nal_unit: [u8; 25] = [
        0x67, 0x4d, 0x40, 0x0a, 0xec, 0xa1, 0x42, 0x3f, 0x2e, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20,
        0x00, 0x00, 0x03, 0x02, 0x81, 0xe2, 0x44, 0xb2, 0xc0,
    ];

    assert_eq!(parsed_max_num_reorder_frames(&nal_unit), Some(2));
}

#[test]
fn h264_configuration_rejects_a_parameter_set_running_past_the_record() {
    #[rustfmt::skip]
    let record: [u8; 51] = [
        0x01, 0x64, 0x00, 0x1e, 0xff, 0xe1, 0x00, 0x1e, 0x67, 0x64, 0x00, 0x1e, 0xac, 0xd9, 0x40, 0xd8,
        0x3d, 0xe6, 0xff, 0xf0, 0x35, 0x50, 0x35, 0x61, 0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03,
        0x00, 0x32, 0x0f, 0x16, 0x2d, 0x96, 0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd,
        0xf8, 0xf8, 0x00,
    ];

    assert!(parse_parameter_sets_from_configuration_record(&record).is_some());
    assert!(parse_parameter_sets_from_configuration_record(&record[..12]).is_none());
}

#[test]
fn h264_max_num_reorder_frames_falls_back_to_the_level_when_unstated() {
    // A Baseline profile sequence parameter set with no video usability information, 54 by 30 macroblocks at
    // level 3.0. The level allows 8100 macroblocks of decoded picture buffer, so 8100 / 1620 frames may reorder.
    let nal_unit: [u8; 9] = [0x67, 0x42, 0x00, 0x1e, 0xda, 0x03, 0x60, 0xf6, 0x40];

    assert_eq!(parsed_max_num_reorder_frames(&nal_unit), Some(5));
}

#[test]
fn h264_max_num_reorder_frames_is_zero_for_a_frame_of_over_four_billion_macroblocks() {
    // A Baseline profile sequence parameter set with no video usability information, 65536 by 65536 macroblocks
    // at level 3.0. No frame of that size fits in the decoded picture buffer of the level.
    let nal_unit: [u8; 15] = [
        0x67, 0x42, 0x00, 0x1e, 0xda, 0x00, 0x00, 0x40, 0x00, 0x00, 0x03, 0x00, 0x20, 0x00, 0x19,
    ];

    assert_eq!(parsed_max_num_reorder_frames(&nal_unit), Some(0));
}

#[test]
fn h264_max_num_reorder_frames_infers_zero_from_profile_constraints() {
    // ITU-T H.264 (08/2024), E.2.1: With no stated max_num_reorder_frames, constraint_set3_flag
    // implies zero only for the listed profiles. These SPSs describe 54 by 30 macroblocks at level 3.0,
    // so the otherwise inferred MaxDpbFrames is 5. Exercise both ways the restriction can be absent.
    let without_vui: [u8; 9] = [0x67, 0x64, 0x10, 0x1e, 0xac, 0xb8, 0x1b, 0x07, 0xb2];
    let without_bitstream_restriction: [u8; 10] = [0x67, 0x64, 0x10, 0x1e, 0xac, 0xb8, 0x1b, 0x07, 0xb4, 0x01];

    let check_inference = |nal_unit: &mut [u8]| {
        for profile_idc in [44u8, 86, 100, 110, 122, 244] {
            nal_unit[1] = profile_idc;
            nal_unit[2] = 0x10; // constraint_set3_flag
            assert_eq!(parsed_max_num_reorder_frames(nal_unit), Some(0));
            nal_unit[2] = 0;
            assert_eq!(parsed_max_num_reorder_frames(nal_unit), Some(5));
        }

        // Profile 118 shares the parsed SPS syntax but is outside the list for this inference rule.
        nal_unit[1] = 118;
        nal_unit[2] = 0x10;
        assert_eq!(parsed_max_num_reorder_frames(nal_unit), Some(5));
    };
    check_inference(&mut without_vui.clone());
    check_inference(&mut without_bitstream_restriction.clone());
}

#[test]
fn h264_nal_unit_with_the_forbidden_zero_bit_set_gives_nothing() {
    let nal_unit: [u8; 8] = [0x86, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80];
    assert!(
        high_dynamic_range_metadata_of_nal_unit(&nal_unit)
            .content_light_level_information
            .is_none()
    );
}

#[test]
fn h264_sei_gives_the_mastering_display_and_content_light_levels() {
    #[rustfmt::skip]
    let nal_unit: [u8; 35] = [
        0x06, // SEI
        0x90, 0x04, 0x03, 0xe8, 0x01, 0x90,
        0x89, 0x18,
        0x33, 0xc2, 0x86, 0xc4, 0x1d, 0x4c, 0x0b, 0xb8, 0x84, 0xd0, 0x3e, 0x80,
        0x3d, 0x13, 0x40, 0x42,
        0x00, 0x98, 0x96, 0x80,
        0x00, 0x00, 0x03, 0x00, 0x32,
        0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    expect_h26x_mastering_display_color_volume(&metadata);
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_frame_average_light_level, 400);
    }
}

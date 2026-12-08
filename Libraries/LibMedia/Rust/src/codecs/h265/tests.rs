/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::color::coding_independent_code_points::{ColorPrimaries, MatrixCoefficients, TransferCharacteristics};

#[test]
fn h265_configuration_record_matches_its_codec_string() {
    let record: [u8; 13] = [1, 0x01, 0x60, 0x00, 0x00, 0x00, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x00, 93];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("hvc1.1.6.L93.B0");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().h265_parameters().unwrap());
}

#[test]
fn h265_configuration_record_reads_the_profile_space_and_tier() {
    let record: [u8; 13] = [1, 0x6c, 0x00, 0x00, 0x00, 0x01, 0x90, 0x12, 0x34, 0x56, 0x78, 0x9a, 255];

    let parameters = parse_configuration_record(&record);
    assert!(parameters.is_some());

    let codec = parse_codec_parameters_string("hvc1.A12.80000000.H255.90.12.34.56.78.9a");
    assert!(codec.is_some());
    assert_eq!(parameters.unwrap(), *codec.unwrap().h265_parameters().unwrap());
}

#[test]
fn h265_configuration_record_rejects_invalid_wrapper() {
    let record: [u8; 13] = [1, 0x01, 0x60, 0, 0, 0, 0xb0, 0, 0, 0, 0, 0, 93];

    let mut unsupported_version = record;
    unsupported_version[0] = 2;
    assert!(parse_configuration_record(&unsupported_version).is_none());
    assert!(parse_configuration_record(&record[..12]).is_none());
}

// The video, sequence and picture parameter sets from the hvcC record of an HEVC Main profile file. The sequence
// set's 0x000003 sequences are emulation prevention bytes, so its ids only land correctly if they are dropped.
#[rustfmt::skip]
pub(crate) const HEVC_VIDEO_PARAMETER_SET: [u8; 24] = [
    0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03,
    0x00, 0x00, 0x03, 0x00, 0x3f, 0x95, 0x98, 0x09,
];
#[rustfmt::skip]
pub(crate) const HEVC_SEQUENCE_PARAMETER_SET: [u8; 42] = [
    0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
    0x00, 0x3f, 0xa0, 0x05, 0x02, 0x01, 0x69, 0x65, 0x95, 0x9a, 0x49, 0x32, 0xbc, 0x04, 0x04, 0x00,
    0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x78, 0x20,
];
pub(crate) const HEVC_PICTURE_PARAMETER_SET: [u8; 7] = [0x44, 0x01, 0xc1, 0x72, 0xb4, 0x62, 0x40];

pub(crate) fn hevc_configuration_record_from(video: &[u8], sequence: &[u8], picture: &[u8]) -> Vec<u8> {
    let mut fixed_header = [0u8; 23];
    fixed_header[0] = 1; // configurationVersion
    fixed_header[21] = 0xf3; // lengthSizeMinusOne of 3, so a four-byte prefix
    fixed_header[22] = 3; // numOfArrays

    let mut record: Vec<u8> = Vec::new();
    record.extend_from_slice(&fixed_header);

    let mut append_array = |nal_unit_type: u8, nal_unit: &[u8]| {
        record.push(0x80 | nal_unit_type); // array_completeness
        record.push(0);
        record.push(1); // numNalus
        record.push((nal_unit.len() >> 8) as u8);
        record.push(nal_unit.len() as u8);
        record.extend_from_slice(nal_unit);
    };
    append_array(32, video);
    append_array(33, sequence);
    append_array(34, picture);
    record
}

#[test]
fn h265_nal_unit_header_spans_two_bytes() {
    let header = parse_nal_unit_header(&HEVC_SEQUENCE_PARAMETER_SET);
    assert!(header.is_some());
    let Some(header) = header else {
        return;
    };
    assert_eq!(header.nal_unit_type, 33);
    assert_eq!(header.nuh_layer_id, 0);
    assert_eq!(header.temporal_id, 0);
    assert!(!is_coded_slice(&header));

    // The type occupies the six bits below the forbidden zero bit, so H.264's mask would read 2 rather than 33.
    assert_eq!(HEVC_SEQUENCE_PARAMETER_SET[0] & 0x1f, 2);

    let mut nal_unit = HEVC_SEQUENCE_PARAMETER_SET;
    assert!(parse_nal_unit_header(&nal_unit[..1]).is_none());
    nal_unit[0] |= 0x80; // forbidden_zero_bit
    assert!(parse_nal_unit_header(&nal_unit).is_none());
    nal_unit = HEVC_SEQUENCE_PARAMETER_SET;
    nal_unit[1] &= !0x07; // nuh_temporal_id_plus1 of zero
    assert!(parse_nal_unit_header(&nal_unit).is_none());
}

#[test]
fn h265_sequence_parameter_set_returns_its_ids_and_reorder_depth() {
    let parameter_set = parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.sps_seq_parameter_set_id, 0);
    assert_eq!(parameter_set.sps_video_parameter_set_id, 0);
    assert_eq!(parameter_set.sps_max_num_reorder_pics, 2);

    assert!(parse_sequence_parameter_set(&HEVC_VIDEO_PARAMETER_SET).is_none());
    assert!(parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET[..6]).is_none());
}

// x265's sequence parameter set for a 4:4:4 RGB stream, which states an identity matrix in its VUI.
#[rustfmt::skip]
const HEVC_RGB_SEQUENCE_PARAMETER_SET: [u8; 43] = [
    0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x3c, 0x90, 0x01, 0x41, 0x01, 0xe2, 0xcb, 0x2b, 0x34, 0x92, 0x65, 0x78, 0x0b, 0x70, 0x20, 0x20,
    0x00, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x06, 0x42,
];

// A 4:4:4 sequence parameter set whose VUI follows scaling lists, PCM, three short-term reference picture sets (the
// second predicted from the first) and two long-term reference pictures. It states BT.709 primaries, the sRGB transfer
// and an identity matrix in full range.
#[rustfmt::skip]
const HEVC_SEQUENCE_PARAMETER_SET_WITH_REFERENCE_PICTURE_SETS: [u8; 76] = [
    0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
    0x00, 0x5d, 0x90, 0x01, 0x41, 0x01, 0xe2, 0xcb, 0x2b, 0xc9, 0x27, 0xaa, 0xaa, 0xaa, 0xed, 0x34,
    0xd3, 0x4d, 0x34, 0xd3, 0x4d, 0x34, 0xd3, 0x4d, 0x34, 0xd3, 0x4d, 0x34, 0xd3, 0x4d, 0x34, 0xd3,
    0x4d, 0x34, 0xd3, 0x4d, 0x34, 0xd3, 0x4a, 0xaa, 0xf7, 0x7c, 0x46, 0xbf, 0xf6, 0x15, 0xec, 0x16,
    0x12, 0xff, 0xf0, 0x00, 0x10, 0x00, 0x1b, 0x70, 0x10, 0xd0, 0x00, 0x08,
];

#[test]
fn h265_sequence_parameter_set_reads_its_chroma_format_and_colour_description() {
    let parameter_set = parse_sequence_parameter_set(&HEVC_RGB_SEQUENCE_PARAMETER_SET);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.chroma_format_idc, 3);
    assert_eq!(parameter_set.cicp.matrix_coefficients(), MatrixCoefficients::Identity);
    assert_eq!(parameter_set.cicp.video_full_range_flag(), VideoFullRangeFlag::Full);

    let parameter_set = parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.chroma_format_idc, 1);
}

#[test]
fn h265_sequence_parameter_set_reads_the_colour_description_past_reference_picture_sets() {
    let parameter_set = parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET_WITH_REFERENCE_PICTURE_SETS);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.chroma_format_idc, 3);
    assert_eq!(parameter_set.sps_max_num_reorder_pics, 2);
    assert_eq!(parameter_set.cicp.color_primaries(), ColorPrimaries::BT709);
    assert_eq!(
        parameter_set.cicp.transfer_characteristics(),
        TransferCharacteristics::SRGB
    );
    assert_eq!(parameter_set.cicp.matrix_coefficients(), MatrixCoefficients::Identity);
    assert_eq!(parameter_set.cicp.video_full_range_flag(), VideoFullRangeFlag::Full);
}

#[test]
fn h265_sequence_parameter_set_without_a_readable_colour_description_reports_unspecified_color() {
    // Cut well before the VUI, but after every field a decoder is configured from.
    let parameter_set = parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET_WITH_REFERENCE_PICTURE_SETS[..56]);
    assert!(parameter_set.is_some());
    let Some(parameter_set) = parameter_set else {
        return;
    };
    assert_eq!(parameter_set.chroma_format_idc, 3);
    assert_eq!(parameter_set.cicp, CodingIndependentCodePoints::default());
}

// The HEVC sequence parameter set above, with a conformance window that crops 8 columns on the right and 4 rows at the
// bottom.
#[rustfmt::skip]
pub(crate) const HEVC_CROPPED_SEQUENCE_PARAMETER_SET: [u8; 43] = [
    0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03,
    0x00, 0x3f, 0xa0, 0x05, 0x02, 0x01, 0x69, 0xcb, 0x79, 0x65, 0x66, 0x92, 0x4c, 0xaf, 0x01, 0x01,
    0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x1e, 0x08,
];

// A record built from the parameter sets of a record that an encoder wrote holds the same sets and format.
#[test]
fn h265_configuration_record_holds_the_stored_parameter_sets() {
    let original = representative_configuration_record_for_profile(Profile::Main);
    let original_sets = parse_parameter_sets_from_configuration_record(original).unwrap();

    let mut store = ParameterSetStore::new();
    for nal_unit in &original_sets.picture {
        store.apply_nal_unit(nal_unit).unwrap();
    }
    store.apply_nal_unit(original_sets.sequence[0]).unwrap();
    // The PPS can't be used without its SPS, nor the SPS without its VPS.
    assert!(configuration_record_from_parameter_sets(&store).is_none());
    for nal_unit in &original_sets.video {
        store.apply_nal_unit(nal_unit).unwrap();
    }

    let record = configuration_record_from_parameter_sets(&store).unwrap();
    // configurationVersion through lengthSizeMinusOne describe the same format, and the NAL units have 4-byte lengths.
    let fields_before_the_arrays: usize = 22;
    assert_eq!(
        &record[..fields_before_the_arrays],
        &original[..fields_before_the_arrays]
    );

    let sets = parse_parameter_sets_from_configuration_record(&record).unwrap();
    assert_eq!(sets.nal_unit_length_size, 4);
    let have_the_same_contents = |sets: &Vec<&[u8]>, original_sets: &Vec<&[u8]>| {
        if sets.len() != original_sets.len() {
            return false;
        }
        for i in 0..sets.len() {
            if sets[i] != original_sets[i] {
                return false;
            }
        }
        true
    };
    assert!(have_the_same_contents(&sets.video, &original_sets.video));
    assert!(have_the_same_contents(&sets.sequence, &original_sets.sequence));
    assert!(have_the_same_contents(&sets.picture, &original_sets.picture));
}

#[test]
fn h265_video_and_picture_parameter_sets_return_their_ids() {
    let video_parameter_set = parse_video_parameter_set(&HEVC_VIDEO_PARAMETER_SET);
    assert!(video_parameter_set.is_some());
    if let Some(video_parameter_set) = video_parameter_set {
        assert_eq!(video_parameter_set.vps_video_parameter_set_id, 0);
    }

    let picture_parameter_set = parse_picture_parameter_set(&HEVC_PICTURE_PARAMETER_SET);
    assert!(picture_parameter_set.is_some());
    if let Some(picture_parameter_set) = picture_parameter_set {
        assert_eq!(picture_parameter_set.pps_pic_parameter_set_id, 0);
        assert_eq!(picture_parameter_set.pps_seq_parameter_set_id, 0);
    }

    assert!(parse_video_parameter_set(&HEVC_PICTURE_PARAMETER_SET).is_none());
    assert!(parse_picture_parameter_set(&HEVC_VIDEO_PARAMETER_SET).is_none());
}

#[test]
fn h265_representative_records_match_the_profiles_they_stand_in_for() {
    struct ProfileCase {
        profile_idc: u8,
        constraint_indicator_flags: [u8; 6],
        bit_depth: u8,
    }
    // The range extensions profiles share profile_idc 4 and are told apart by their constraint flags.
    let cases: [ProfileCase; 8] = [
        ProfileCase {
            profile_idc: 1,
            constraint_indicator_flags: [0x90, 0, 0, 0, 0, 0],
            bit_depth: 8,
        },
        ProfileCase {
            profile_idc: 2,
            constraint_indicator_flags: [0x90, 0, 0, 0, 0, 0],
            bit_depth: 10,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x99, 0x88, 0, 0, 0, 0],
            bit_depth: 12,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x9d, 0x08, 0, 0, 0, 0],
            bit_depth: 10,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x99, 0x08, 0, 0, 0, 0],
            bit_depth: 12,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x9e, 0x08, 0, 0, 0, 0],
            bit_depth: 8,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x9c, 0x08, 0, 0, 0, 0],
            bit_depth: 10,
        },
        ProfileCase {
            profile_idc: 4,
            constraint_indicator_flags: [0x98, 0x08, 0, 0, 0, 0],
            bit_depth: 12,
        },
    ];

    for profile_case in &cases {
        let parameters = Parameters {
            profile_idc: profile_case.profile_idc,
            constraint_indicator_flags: profile_case.constraint_indicator_flags,
            ..Default::default()
        };
        let profile = parameters.profile();
        assert!(profile.is_some());
        let Some(profile) = profile else {
            continue;
        };

        let record = representative_configuration_record_for_profile(profile);
        assert!(!record.is_empty());

        // The record has to describe the profile it is filed under, or it would answer for the wrong one.
        let record_parameters = parse_configuration_record(record);
        assert!(record_parameters.is_some());
        if let Some(record_parameters) = record_parameters {
            assert_eq!(record_parameters.profile_idc, profile_case.profile_idc);
            assert_eq!(
                record_parameters.constraint_indicator_flags,
                profile_case.constraint_indicator_flags
            );
        }

        let sets = parse_parameter_sets_from_configuration_record(record);
        assert!(sets.is_some());
        let Some(sets) = sets else {
            continue;
        };
        assert_eq!(sets.video.len(), 1);
        assert_eq!(sets.sequence.len(), 1);
        assert_eq!(sets.picture.len(), 1);

        // The bit depth a profile allows is what a decoder judges, so the stored set has to carry it.
        if sets.sequence.len() == 1 {
            let sequence_set = parse_sequence_parameter_set(sets.sequence[0]);
            assert!(sequence_set.is_some());
            if let Some(sequence_set) = sequence_set {
                assert_eq!(sequence_set.bit_depth_luma, profile_case.bit_depth);
            }
        }
    }
}

#[test]
fn h265_profiles_cover_the_ones_that_only_constrain_others() {
    let profile_of = |profile_space: u8, profile_idc: u8, flags: [u8; 6], compatibility_flags: u32| {
        let parameters = Parameters {
            profile_space,
            profile_idc,
            constraint_indicator_flags: flags,
            profile_compatibility_flags: compatibility_flags,
            ..Default::default()
        };
        parameters.profile()
    };
    let expect_profile = |flags: [u8; 6], expected: Profile| {
        let profile = profile_of(0, 4, flags, 0);
        assert!(profile.is_some());
        if let Some(profile) = profile {
            assert_eq!(profile as u8, expected as u8);
        }
    };

    // A profile allowing more than the stream states covers it, so these resolve to the profile they constrain.
    expect_profile([0x9f, 0xa8, 0, 0, 0, 0], Profile::Main); // Main Still Picture
    expect_profile([0x9d, 0xa8, 0, 0, 0, 0], Profile::Main10); // Main 10 Intra
    expect_profile([0x9e, 0x28, 0, 0, 0, 0], Profile::Main444); // Main 4:4:4 Intra

    // ITU-T H.265 (07/2024), A.3.2: stated conformance to a tighter profile is what a decoder need only support,
    // whatever profile the stream names.
    let expect_claimed_profile = |profile_idc: u8, flags: [u8; 6], compatibility_flags: u32, expected: Profile| {
        let profile = profile_of(0, profile_idc, flags, compatibility_flags);
        assert!(profile.is_some());
        if let Some(profile) = profile {
            assert_eq!(profile as u8, expected as u8);
        }
    };
    expect_claimed_profile(4, [0x99, 0x88, 0, 0, 0, 0], 1u32 << 1, Profile::Main);
    expect_claimed_profile(4, [0x98, 0x08, 0, 0, 0, 0], 1u32 << 2, Profile::Main10);
    // A Main 10 stream that is really 8-bit says so, and needs only a Main decoder.
    expect_claimed_profile(2, [0x90, 0, 0, 0, 0, 0], (1u32 << 1) | (1u32 << 2), Profile::Main);
    // Naming Main 10 without claiming Main leaves it at Main 10.
    expect_claimed_profile(2, [0x90, 0, 0, 0, 0, 0], 1u32 << 2, Profile::Main10);
    // Main decoders decode Main Still Picture streams, whether they name the profile or only claim it.
    expect_claimed_profile(3, [0x90, 0, 0, 0, 0, 0], 0, Profile::Main);
    expect_claimed_profile(4, [0x99, 0x88, 0, 0, 0, 0], 1u32 << 3, Profile::Main);

    // A profile space other than zero names a different set of profiles entirely.
    assert!(profile_of(1, 1, [0x90, 0, 0, 0, 0, 0], 0).is_none());
    // Profiles no record was captured for are left unanswerable.
    for profile_idc in [0u8, 5, 9, 11] {
        assert!(profile_of(0, profile_idc, [0x90, 0, 0, 0, 0, 0], 0).is_none());
    }
    // Monochrome and bit depths beyond 12 have no record to answer with.
    assert!(profile_of(0, 4, [0x9e, 0x40, 0, 0, 0, 0], 0).is_none());
    assert!(profile_of(0, 4, [0x80, 0x08, 0, 0, 0, 0], 0).is_none());
}

#[test]
fn h265_canonical_parameters_resolve_back_to_their_profile() {
    for profile in [
        Profile::Main,
        Profile::Main10,
        Profile::Main12,
        Profile::Main422_10,
        Profile::Main422_12,
        Profile::Main444,
        Profile::Main444_10,
        Profile::Main444_12,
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
fn h265_configuration_supplies_every_parameter_set_type() {
    let record = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    let sets = parse_parameter_sets_from_configuration_record(&record);
    assert!(sets.is_some());
    let Some(sets) = sets else {
        return;
    };
    assert_eq!(sets.nal_unit_length_size, 4);
    assert_eq!(sets.video.len(), 1);
    assert_eq!(sets.sequence.len(), 1);
    assert_eq!(sets.picture.len(), 1);
    if sets.sequence.len() == 1 {
        assert_eq!(sets.sequence[0].len(), HEVC_SEQUENCE_PARAMETER_SET.len());
    }
    if sets.picture.len() == 1 {
        assert_eq!(sets.picture[0].len(), HEVC_PICTURE_PARAMETER_SET.len());
    }
}

#[test]
fn h265_configuration_rejects_records_it_cannot_walk() {
    let record = hevc_configuration_record_from(
        &HEVC_VIDEO_PARAMETER_SET,
        &HEVC_SEQUENCE_PARAMETER_SET,
        &HEVC_PICTURE_PARAMETER_SET,
    );
    assert!(parse_parameter_sets_from_configuration_record(&record).is_some());

    // Shorter than configurationVersion through numOfArrays.
    assert!(parse_parameter_sets_from_configuration_record(&record[..22]).is_none());

    let mut rejected = record.clone();
    rejected[0] = 2; // configurationVersion
    assert!(parse_parameter_sets_from_configuration_record(&rejected).is_none());

    rejected = record.clone();
    rejected[21] = 0xf2; // lengthSizeMinusOne of 2
    assert!(parse_parameter_sets_from_configuration_record(&rejected).is_none());

    // A record cut short of the sets it promises keeps what it managed to carry.
    let truncated = parse_parameter_sets_from_configuration_record(&record[..record.len() - 20]);
    assert!(truncated.is_some());
    if let Some(truncated) = truncated {
        assert_eq!(truncated.video.len(), 1);
        assert_eq!(truncated.picture.len(), 0);
    }
}

#[test]
fn h265_parameter_store_keys_every_set_type_by_id() {
    let mut store = ParameterSetStore::new();
    assert!(store.apply_nal_unit(&HEVC_VIDEO_PARAMETER_SET).unwrap());
    assert!(store.apply_nal_unit(&HEVC_SEQUENCE_PARAMETER_SET).unwrap());
    assert!(store.apply_nal_unit(&HEVC_PICTURE_PARAMETER_SET).unwrap());

    // A repeated definition is not a change.
    assert!(!store.apply_nal_unit(&HEVC_SEQUENCE_PARAMETER_SET).unwrap());

    assert_eq!(store.video_parameter_sets().len(), 1);
    assert_eq!(store.sequence_parameter_sets().len(), 1);
    assert_eq!(store.picture_parameter_sets().len(), 1);
    assert!(store.video_parameter_set(0).is_some());
    assert!(store.sequence_parameter_set(0).is_some());
    assert!(store.picture_parameter_set(0).is_some());
    assert!(store.sequence_parameter_set(1).is_none());
    if let Some(set) = store.sequence_parameter_set(0) {
        assert_eq!(set.parameters.sps_max_num_reorder_pics, 2);
    }
}

#[test]
fn h265_parameter_store_keeps_enhancement_layer_sets_apart() {
    let mut store = ParameterSetStore::new();
    let mut enhancement_layer_set = HEVC_SEQUENCE_PARAMETER_SET;
    enhancement_layer_set[1] |= 0x08; // nuh_layer_id of one

    assert!(store.apply_nal_unit(&enhancement_layer_set).unwrap());
    assert!(!store.apply_nal_unit(&enhancement_layer_set).unwrap());
    assert_eq!(store.sequence_parameter_sets().len(), 0);
    assert_eq!(store.enhancement_layer_sets().len(), 1);

    // The base layer's set of the same id is held alongside it.
    assert!(store.apply_nal_unit(&HEVC_SEQUENCE_PARAMETER_SET).unwrap());
    assert_eq!(store.sequence_parameter_sets().len(), 1);
    assert_eq!(store.enhancement_layer_sets().len(), 1);
}

#[test]
fn h265_parameter_store_keeps_enhancement_layer_sets_that_leave_their_format_to_the_video_parameter_set() {
    // Sequence parameter sets of layer 1 with sps_ext_or_max_sub_layers_minus1 of 7, and IDs of 1 and 0.
    let set_with_id_1: [u8; 5] = [0x42, 0x09, 0x0e, 0xa0, 0x80];
    let set_with_id_0: [u8; 4] = [0x42, 0x09, 0x0f, 0x80];

    let mut store = ParameterSetStore::new();
    assert!(store.apply_nal_unit(&set_with_id_1).unwrap());
    assert!(!store.apply_nal_unit(&set_with_id_1).unwrap());
    assert!(store.apply_nal_unit(&set_with_id_0).unwrap());
    assert_eq!(store.enhancement_layer_sets().len(), 2);
    assert_eq!(store.sequence_parameter_sets().len(), 0);
}

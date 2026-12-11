/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::codec_parameters::parse_codec_parameters_string;
use crate::codecs::hdr10_plus::{HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE, hdr10_plus_maximum_scene_luminance};
use crate::color::coding_independent_code_points::{ColorPrimaries, MatrixCoefficients, TransferCharacteristics};
use crate::test_support::{assert_approximate, assert_approximate_with_error};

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

#[test]
fn h265_video_parameter_sets_can_be_restricted_to_the_base_layer() {
    // The start of a video parameter set of two layers, as VideoToolbox writes for a stream with alpha.
    let two_layers: [u8; 8] = [0x40, 0x01, 0x0c, 0x11, 0xff, 0xff, 0x01, 0x60];
    assert!(video_parameter_set_declares_enhancement_layers(&two_layers));

    let mut restricted = two_layers;
    restrict_video_parameter_set_to_base_layer(&mut restricted);
    assert!(!video_parameter_set_declares_enhancement_layers(&restricted));
    // Only the layer count changes, which leaves the set its ID, its flags and its sub-layer count.
    let expected: [u8; 8] = [0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60];
    assert_eq!(restricted, expected);

    // A set of one layer is left alone, as is anything that is not a video parameter set.
    assert!(!video_parameter_set_declares_enhancement_layers(
        &HEVC_VIDEO_PARAMETER_SET
    ));
    let mut untouched_set = HEVC_VIDEO_PARAMETER_SET;
    restrict_video_parameter_set_to_base_layer(&mut untouched_set);
    assert_eq!(untouched_set, HEVC_VIDEO_PARAMETER_SET);
    assert!(!video_parameter_set_declares_enhancement_layers(
        &HEVC_SEQUENCE_PARAMETER_SET
    ));
}

#[test]
fn h265_alpha_channel_information_says_whether_colour_is_premultiplied() {
    // A prefix SEI NAL unit holding alpha_channel_info() with alpha_channel_use_idc of 1, as Apple's encoder writes it.
    let premultiplied: [u8; 9] = [0x4e, 0x01, 0xa5, 0x04, 0x10, 0x00, 0x7f, 0x90, 0x80];
    assert_eq!(alpha_type_of_nal_unit(&premultiplied), Some(AlphaType::Premultiplied));

    let mut straight = premultiplied;
    straight[4] = 0x00; // alpha_channel_use_idc of 0
    assert_eq!(alpha_type_of_nal_unit(&straight), Some(AlphaType::Unpremultiplied));

    let mut cancelled = premultiplied;
    cancelled[4] = 0x90; // alpha_channel_cancel_flag
    assert_eq!(alpha_type_of_nal_unit(&cancelled), Some(AlphaType::Unpremultiplied));

    // A message that the NAL unit ends inside of says nothing.
    let without_trailing_bits: [u8; 5] = [0x4e, 0x01, 0xa5, 0x01, 0x10];
    assert!(alpha_type_of_nal_unit(&without_trailing_bits).is_none());
    let with_trailing_bits: [u8; 6] = [0x4e, 0x01, 0xa5, 0x01, 0x10, 0x80];
    assert_eq!(
        alpha_type_of_nal_unit(&with_trailing_bits),
        Some(AlphaType::Premultiplied)
    );

    // Content light level information says nothing of alpha.
    let other_message: [u8; 9] = [0x4e, 0x01, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80];
    assert!(alpha_type_of_nal_unit(&other_message).is_none());
    assert!(alpha_type_of_nal_unit(&HEVC_SEQUENCE_PARAMETER_SET).is_none());
}

pub(crate) fn expect_h26x_mastering_display_color_volume(metadata: &ColorMetadata) {
    assert!(metadata.mastering_display_color_volume.is_some());
    if let Some(volume) = &metadata.mastering_display_color_volume {
        assert_approximate(volume.green.x, 0.265);
        assert_approximate(volume.green.y, 0.69);
        assert_approximate(volume.blue.x, 0.15);
        assert_approximate(volume.blue.y, 0.06);
        assert_approximate(volume.red.x, 0.68);
        assert_approximate(volume.red.y, 0.32);
        assert_approximate(volume.white_point.x, 0.3127);
        assert_approximate(volume.white_point.y, 0.329);
        assert_approximate(volume.maximum_luminance, 1000.0);
        assert_approximate(volume.minimum_luminance, 0.005);
    }
}

#[test]
fn h265_prefix_sei_gives_the_mastering_display_and_content_light_levels() {
    #[rustfmt::skip]
    let nal_unit: [u8; 40] = [
        0x4e, 0x01, // prefix SEI, layer 0
        0x05, 0x02, 0xaa, 0xbb, // an unregistered user data message, which is skipped
        0x89, 0x18, // mastering display colour volume
        0x33, 0xc2, 0x86, 0xc4, 0x1d, 0x4c, 0x0b, 0xb8, 0x84, 0xd0, 0x3e, 0x80,
        0x3d, 0x13, 0x40, 0x42,
        0x00, 0x98, 0x96, 0x80,
        0x00, 0x00, 0x03, 0x00, 0x32, // an emulation prevention byte follows the two zero bytes
        0x90, 0x04, // content light level information
        0x03, 0xe8, 0x01, 0x90,
        0x80, // RBSP trailing bits
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    expect_h26x_mastering_display_color_volume(&metadata);
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1000);
        assert_eq!(information.maximum_frame_average_light_level, 400);
    }
}

#[test]
fn h265_sei_message_running_past_its_nal_unit_is_ignored() {
    #[rustfmt::skip]
    let nal_unit: [u8; 12] = [
        0x4e, 0x01,
        0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, // a complete content light level message
        0x89, 0x18, 0x33, 0xc2, // a mastering display colour volume with only one of its fields
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.mastering_display_color_volume.is_none());
    assert!(metadata.content_light_level_information.is_some());
    if let Some(information) = metadata.content_light_level_information {
        assert_eq!(information.maximum_content_light_level, 1000);
    }
}

#[test]
fn h265_sei_mastering_display_with_an_unspecified_peak_is_left_out() {
    // A maximum luminance code of 200,000,000 is outside the range H.265 gives meaning to.
    #[rustfmt::skip]
    let nal_unit: [u8; 36] = [
        0x4e, 0x01,
        0x89, 0x18,
        0x33, 0xc2, 0x86, 0xc4, 0x1d, 0x4c, 0x0b, 0xb8, 0x84, 0xd0, 0x3e, 0x80, 0x3d, 0x13, 0x40, 0x42,
        0x0b, 0xeb, 0xc2, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x32,
        0x90, 0x04, 0x03, 0xe8, 0x01, 0x90,
        0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.mastering_display_color_volume.is_none());
    assert!(metadata.content_light_level_information.is_some());
}

#[test]
fn h265_sei_mastering_display_with_a_zero_minimum_is_kept() {
    #[rustfmt::skip]
    let nal_unit: [u8; 36] = [
        0x4e, 0x01,
        0x89, 0x18,
        0x33, 0xc2, 0x86, 0xc4, 0x1d, 0x4c, 0x0b, 0xb8, 0x84, 0xd0, 0x3e, 0x80, 0x3d, 0x13, 0x40, 0x42,
        0x00, 0x98, 0x96, 0x80,
        0x00, 0x00, 0x03, 0x00, 0x00,
        0x90, 0x04, 0x03, 0xe8, 0x01, 0x90,
        0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.mastering_display_color_volume.is_some());
    if let Some(volume) = metadata.mastering_display_color_volume {
        assert_approximate(volume.maximum_luminance, 1000.0);
        assert_eq!(volume.minimum_luminance, 0.0f32);
    }
}

#[test]
fn h265_sei_message_whose_size_overflows_is_ignored() {
    // Without its overflow being caught, a size of 16,843,009 0xFF bytes and a 0x05 adds up to 4.
    let mut nal_unit: Vec<u8> = vec![0x4e, 0x01, 0x90];
    nal_unit.resize(nal_unit.len().wrapping_add(16_843_009), 0xff);
    nal_unit.extend_from_slice(&[0x05, 0x03, 0xe8, 0x01, 0x90, 0x80]);

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.content_light_level_information.is_none());
}

#[test]
fn h265_sei_message_running_into_the_trailing_bits_is_ignored() {
    // A content light level message missing its last byte, which the RBSP stop byte would otherwise complete.
    let nal_unit: [u8; 8] = [0x4e, 0x01, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x80];
    assert!(
        high_dynamic_range_metadata_of_nal_unit(&nal_unit)
            .content_light_level_information
            .is_none()
    );
}

#[test]
fn h265_nal_units_other_than_base_layer_prefix_sei_give_nothing() {
    // A suffix SEI, a prefix SEI in layer 1 and a sequence parameter set, each followed by a content light level.
    let nal_units: [[u8; 9]; 3] = [
        [0x50, 0x01, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80],
        [0x4e, 0x09, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80],
        [0x42, 0x01, 0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80],
    ];

    for nal_unit in &nal_units {
        let metadata = high_dynamic_range_metadata_of_nal_unit(nal_unit);
        assert!(metadata.content_light_level_information.is_none());
    }
}

// One processing window whose maxscl is (1294, 3641, 1064), in units of 0.00001 of 10000 cd/m².
#[rustfmt::skip]
pub(crate) const HDR10_PLUS_WITH_ONE_WINDOW: [u8; 25] = [
    0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x0a, 0x1c, 0x0e, 0x39, 0x02,
    0x14, 0x01, 0x0a, 0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
];

#[test]
fn h265_prefix_sei_gives_the_hdr10_plus_scene_peak() {
    #[rustfmt::skip]
    let nal_unit: [u8; 36] = [
        0x4e, 0x01, // prefix SEI, layer 0
        0x04, 0x19, // user data registered by ITU-T T.35
        0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x0a, 0x1c, 0x0e, 0x39, 0x02,
        0x14, 0x01, 0x0a, 0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
        0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, // content light level information
        0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_some());
    if let Some(luminance) = metadata.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 364.1, 0.01);
    }
    assert!(metadata.content_light_level_information.is_some());
}

#[test]
fn h265_sei_itu_t_t35_message_too_large_to_be_hdr10_plus_is_skipped() {
    // HDR10+ that would still read as such with the padding after it, then a content light level.
    let mut message: Vec<u8> = HDR10_PLUS_WITH_ONE_WINDOW.to_vec();
    while message.len() <= HDR10_PLUS_MAXIMUM_T35_MESSAGE_SIZE {
        message.push(0x11);
    }

    let mut nal_unit: Vec<u8> = vec![0x4e, 0x01, 0x04];
    let mut size = message.len();
    loop {
        nal_unit.push(size.min(0xff) as u8);
        if size < 0xff {
            break;
        }
        size = size.wrapping_sub(0xff);
    }
    nal_unit.extend_from_slice(&message);
    nal_unit.extend_from_slice(&[0x90, 0x04, 0x03, 0xe8, 0x01, 0x90, 0x80]);

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_none());
    assert!(metadata.content_light_level_information.is_some());
}

#[test]
fn h265_prefix_sei_hdr10_plus_drops_its_emulation_prevention_bytes() {
    // The maxscl (0, 0, 3641) codes two zero bytes followed by a byte below 4, so an emulation prevention byte splits it.
    #[rustfmt::skip]
    let nal_unit: [u8; 31] = [
        0x4e, 0x01,
        0x04, 0x19,
        0xb5, 0x00, 0x3c, 0x00, 0x01, 0x04, 0x01, 0x40, 0x00, 0x0c, 0x80, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x07, 0x1c, 0x80, 0x00, 0x04, 0x08, 0x01, 0x90, 0x00, 0x00,
        0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_some());
    if let Some(luminance) = metadata.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 364.1, 0.01);
    }

    // Read with the emulation prevention byte left in, the same message gives another peak.
    let escaped_message = hdr10_plus_maximum_scene_luminance(&nal_unit[4..30]);
    assert!(escaped_message.is_none_or(|luminance| (luminance - 364.1f32).abs() > 0.01f32));
}

// These are the first two RPUs of Chromium's glass-blowing2-dolby-vision-profile-8-1-frag.mp4, whose level 1 maximums
// FFmpeg reads as 3615 and 3687.
#[test]
fn h265_dolby_vision_nal_unit_gives_the_level_1_scene_peak() {
    #[rustfmt::skip]
    let first_nal_unit: [u8; 165] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0x50, 0x6f, 0x00, 0x3f, 0xf8, 0x01, 0xff,
        0xc0, 0x0f, 0xff, 0xd0, 0x00, 0x00, 0x08, 0x00, 0x00, 0x06, 0x80, 0x00, 0x00, 0x40, 0x00, 0x00,
        0x34, 0x00, 0x00, 0x03, 0x02, 0x00, 0x00, 0x03, 0x01, 0xc9, 0x59, 0x80, 0x00, 0x0d, 0x7a, 0x89,
        0x59, 0xbe, 0x7f, 0x3a, 0xc7, 0x09, 0x59, 0x91, 0x32, 0x80, 0x00, 0x00, 0x40, 0x00, 0x00, 0x03,
        0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x07, 0x0d, 0x88, 0x90, 0xc0, 0x61,
        0x82, 0x97, 0x8c, 0x23, 0x81, 0x45, 0x00, 0x00, 0x03, 0x00, 0x69, 0x8f, 0x96, 0xbf, 0xff, 0xc0,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x18, 0x08, 0x1f, 0x73, 0x80, 0x54,
        0x60, 0x30, 0x08, 0x01, 0x70, 0xfa, 0xf6, 0x00, 0xc0, 0x28, 0x21, 0x80, 0x08, 0x00, 0x80, 0x06,
        0x06, 0x80, 0x01, 0x00, 0x02, 0x02, 0x28, 0x39, 0x1e, 0x88, 0x05, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x12, 0x0c, 0x1f, 0x40, 0x00, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x59, 0xfc, 0x25, 0x44, 0x80,
    ];
    #[rustfmt::skip]
    let second_nal_unit: [u8; 165] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0x50, 0x6f, 0x00, 0x3f, 0xf8, 0x01, 0xff,
        0xc0, 0x0f, 0xff, 0xd0, 0x00, 0x00, 0x08, 0x00, 0x00, 0x06, 0x80, 0x00, 0x00, 0x40, 0x00, 0x00,
        0x34, 0x00, 0x00, 0x03, 0x02, 0x00, 0x00, 0x03, 0x01, 0xc9, 0x59, 0x80, 0x00, 0x0d, 0x7a, 0x89,
        0x59, 0xbe, 0x7f, 0x3a, 0xc7, 0x09, 0x59, 0x91, 0x32, 0x80, 0x00, 0x00, 0x40, 0x00, 0x00, 0x03,
        0x02, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x07, 0x0d, 0x88, 0x90, 0xc0, 0x61,
        0x82, 0x97, 0x8c, 0x23, 0x81, 0x45, 0x00, 0x00, 0x03, 0x00, 0x69, 0x8f, 0x96, 0xbf, 0xff, 0xc0,
        0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x18, 0x08, 0x1f, 0x73, 0x80, 0x54,
        0x60, 0x30, 0x08, 0x01, 0x73, 0x3b, 0x18, 0x00, 0xc0, 0x28, 0x21, 0x80, 0x08, 0x00, 0x80, 0x06,
        0xa2, 0x6c, 0xb1, 0x00, 0x02, 0x02, 0x30, 0xb9, 0xd9, 0x88, 0x05, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x12, 0x0c, 0x1f, 0x40, 0x00, 0x64, 0x00, 0x00, 0x03, 0x00, 0x00,
        0x4b, 0xf6, 0x1b, 0xb2, 0x80,
    ];

    let first = high_dynamic_range_metadata_of_nal_unit(&first_nal_unit);
    assert!(first.maximum_scene_luminance.is_some());
    if let Some(luminance) = first.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 3330.0, 0.5);
    }
    let second = high_dynamic_range_metadata_of_nal_unit(&second_nal_unit);
    assert!(second.maximum_scene_luminance.is_some());
    if let Some(luminance) = second.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 3918.9, 0.5);
    }
}

#[test]
fn h265_dolby_vision_nal_unit_reusing_a_mapping_gives_the_level_1_scene_peak() {
    // An RPU that reuses an earlier one's mapping and leaves out the colour transform, with a level 1 maximum of 2851.
    #[rustfmt::skip]
    let nal_unit: [u8; 37] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0xc5, 0xfa, 0x60, 0x18, 0x05, 0x04, 0x30,
        0x43, 0x04, 0x30, 0x43, 0x04, 0x30, 0x42, 0xff, 0xf0, 0x60, 0x10, 0x0c, 0xb2, 0x33, 0x33, 0x00,
        0x83, 0xd7, 0xab, 0x17, 0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_some());
    if let Some(luminance) = metadata.maximum_scene_luminance {
        assert_approximate_with_error(luminance, 599.56, 0.5);
    }
}

#[test]
fn h265_dolby_vision_nal_unit_with_a_zero_level_1_maximum_gives_nothing() {
    // The RPU above, with its level 1 maximum cleared.
    #[rustfmt::skip]
    let nal_unit: [u8; 37] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0xc5, 0xfa, 0x60, 0x18, 0x05, 0x04, 0x30,
        0x43, 0x04, 0x30, 0x43, 0x04, 0x30, 0x42, 0xff, 0xf0, 0x60, 0x10, 0x0c, 0x00, 0x03, 0x33, 0x00,
        0x83, 0xd7, 0xab, 0x17, 0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_none());
}

#[test]
fn h265_dolby_vision_level_1_block_shorter_than_its_fields_gives_nothing() {
    // The RPU's level 1 block declares two bytes, which cannot hold its three 12-bit fields.
    #[rustfmt::skip]
    let nal_unit: [u8; 37] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0xc5, 0xfa, 0x60, 0x18, 0x05, 0x04, 0x30,
        0x43, 0x04, 0x30, 0x43, 0x04, 0x30, 0x42, 0xff, 0xf0, 0xc0, 0x40, 0x32, 0xb4, 0xcc, 0xcc, 0x00,
        0x4a, 0x2b, 0x73, 0x8c, 0x80,
    ];

    assert!(
        high_dynamic_range_metadata_of_nal_unit(&nal_unit)
            .maximum_scene_luminance
            .is_none()
    );
}

#[test]
fn h265_dolby_vision_nal_unit_without_display_management_gives_nothing() {
    #[rustfmt::skip]
    let nal_unit: [u8; 47] = [
        0x7c, 0x01, 0x19, 0x08, 0x09, 0x08, 0x40, 0x61, 0x36, 0xc1, 0x3c, 0x00, 0xff, 0xe0, 0x07, 0xff,
        0x00, 0x3f, 0xff, 0x40, 0x00, 0x00, 0x20, 0x00, 0x00, 0x1a, 0x00, 0x00, 0x03, 0x01, 0x00, 0x00,
        0x03, 0x00, 0xd0, 0x00, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0x0f, 0x3e, 0x9d, 0x3e, 0x80,
    ];

    let metadata = high_dynamic_range_metadata_of_nal_unit(&nal_unit);
    assert!(metadata.maximum_scene_luminance.is_none());
}

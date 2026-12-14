/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::codecs::codec_string::consume_two_digit_hexadecimal;
use crate::codecs::nal_unit::{CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE, NALUnitIterator};
use crate::codecs::rbsp_bit_reader::RBSPBitReader;
use crate::codecs::supplemental_enhancement_information::high_dynamic_range_metadata_of_sei_payload;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, VideoFullRangeFlag, color_primaries_from_code_point,
    matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use crate::color::color_metadata::ColorMetadata;
use ak::GenericLexer;
use ak::error::{Error, ErrorOr};

// https://mp4ra.org/registered-types/object-types
pub const OBJECT_TYPE_INDICATION: u8 = 0x21;

// ITU-T H.264 (08/2024), clauses A.2, F.10.1 and G.10.1, limited to the profiles a representative record exists
// for. Baseline and Main come first, since a constraint flag can narrow any other profile down to them.
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Profile {
    Baseline,
    Main,
    Extended,
    High,
    High10,
    High422,
    High444,
    CAVLC444Intra,
    ScalableBaseline,
    ScalableHigh,
    MultiviewHigh,
    StereoHigh,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Parameters {
    pub profile_idc: u8,
    pub constraint_set_flags: u8,
    pub level_idc: u8,
}

impl Parameters {
    // ITU-T H.264 (08/2024), 7.4.2.1.1: "constraint_set0_flag equal to 1 indicates that the coded video sequence obeys
    // all constraints specified in clause A.2.1", the Baseline profile, with constraint_set1_flag saying the same of
    // A.2.2, Main. A stream stating so can be decoded by a decoder for that profile, whatever profile it names.
    // The most constrained profile the stream states conformance to, which is the one a decoder need only
    // support to decode it. Empty for profiles no record exists for.
    pub fn profile(&self) -> Option<Profile> {
        const CONSTRAINT_SET0_FLAG: u8 = 0x80;
        const CONSTRAINT_SET1_FLAG: u8 = 0x40;

        let mut profile = match self.profile_idc {
            66 => Some(Profile::Baseline),
            77 => Some(Profile::Main),
            88 => Some(Profile::Extended),
            100 => Some(Profile::High),
            110 => Some(Profile::High10),
            122 => Some(Profile::High422),
            244 => Some(Profile::High444),
            44 => Some(Profile::CAVLC444Intra),
            83 => Some(Profile::ScalableBaseline),
            86 => Some(Profile::ScalableHigh),
            118 => Some(Profile::MultiviewHigh),
            128 => Some(Profile::StereoHigh),
            _ => None,
        };

        // NB: constraint_set2_flag names the Extended profile, whose streams only an Extended decoder is required to
        // accept (A.2.3), so the named profile is the safer answer.
        if (self.constraint_set_flags & CONSTRAINT_SET1_FLAG) != 0
            && profile.is_none_or(|profile| profile as u8 > Profile::Main as u8)
        {
            profile = Some(Profile::Main);
        }
        if (self.constraint_set_flags & CONSTRAINT_SET0_FLAG) != 0
            && profile.is_none_or(|profile| profile as u8 > Profile::Baseline as u8)
        {
            profile = Some(Profile::Baseline);
        }
        profile
    }
}

pub fn parse_codec_parameters(lexer: &mut GenericLexer<'_, u8>) -> Option<Parameters> {
    if !lexer.consume_specific(b'.') {
        return None;
    }

    let profile_idc = consume_two_digit_hexadecimal(lexer);
    let constraint_set_flags = consume_two_digit_hexadecimal(lexer);
    let level_idc = consume_two_digit_hexadecimal(lexer);
    let (Some(profile_idc), Some(constraint_set_flags), Some(level_idc)) =
        (profile_idc, constraint_set_flags, level_idc)
    else {
        return None;
    };
    if !lexer.is_eof() {
        return None;
    }

    Some(Parameters {
        profile_idc,
        constraint_set_flags,
        level_idc,
    })
}

pub fn parse_configuration_record(record: &[u8]) -> Option<Parameters> {
    const MINIMUM_RECORD_SIZE: usize = 4;
    if record.len() < MINIMUM_RECORD_SIZE {
        return None;
    }

    // Version 1 is the only version defined, and is what distinguishes a configuration record from Annex B data.
    if record[0] != 1 {
        return None;
    }

    Some(Parameters {
        profile_idc: record[1],
        constraint_set_flags: record[2],
        level_idc: record[3],
    })
}

// The parameter sets a decoder is configured from. They are views into the configuration record they were read
// from, so they live only as long as it does. Either collection may be empty.
#[derive(Clone, Debug)]
pub struct ParameterSets<'a> {
    pub sequence: Vec<&'a [u8]>,
    pub picture: Vec<&'a [u8]>,
    pub nal_unit_length_size: u8,
}

impl Default for ParameterSets<'_> {
    fn default() -> Self {
        Self {
            sequence: Vec::new(),
            picture: Vec::new(),
            nal_unit_length_size: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceParameterSet {
    pub seq_parameter_set_id: u8,
    pub max_num_reorder_frames: u8,
    pub profile_idc: u8,
    pub constraint_set_flags: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u8,
    pub bit_depth_luma: u8,
    pub bit_depth_chroma: u8,
    pub cicp: CodingIndependentCodePoints,
    // The size of the decoded frames, after cropping.
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureParameterSet {
    pub pic_parameter_set_id: u8,
    pub seq_parameter_set_id: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredParameterSet<Parameters> {
    pub parameters: Parameters,
    pub nal_unit: Vec<u8>,
}

pub type StoredSPS = StoredParameterSet<SequenceParameterSet>;
pub type StoredPPS = StoredParameterSet<PictureParameterSet>;

// Latest definitions by ID, independently of which parameter sets are active (H.264, 7.4.1.2.1).
#[derive(Clone, Debug)]
pub struct ParameterSetStore {
    // ITU-T H.264 (08/2024), 7.4.2.1.1 and 7.4.2.2: 32 SPS IDs and 256 PPS IDs.
    sequence_indices: [Option<u16>; 32],
    picture_indices: [Option<u16>; 256],
    sequence: Vec<StoredSPS>,
    picture: Vec<StoredPPS>,
}

const NAL_UNIT_HEADER_SIZE: usize = 1;
const FORBIDDEN_ZERO_BIT_MASK: u8 = 0x80;
const NAL_UNIT_TYPE_MASK: u8 = 0x1F;
const SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 7;
const PICTURE_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 8;
const SEQUENCE_PARAMETER_SET_EXTENSION_NAL_UNIT_TYPE: u8 = 13;
const SUBSET_SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 15;
const NAL_REF_IDC_MASK: u8 = 0x60;
const NAL_REF_IDC_SHIFT: u8 = 5;
const FIRST_CODED_SLICE_NAL_UNIT_TYPE: u8 = 1;
const LAST_CODED_SLICE_NAL_UNIT_TYPE: u8 = 5;
const INSTANTANEOUS_DECODING_REFRESH_NAL_UNIT_TYPE: u8 = 5;
const SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE: u8 = 6;

// The profiles whose sequence parameter sets carry the chroma format and scaling matrix fields.
// ITU-T H.264 (08/2024), 7.3.2.1.1.
fn profile_has_chroma_format_fields(profile_idc: u8) -> bool {
    [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile_idc)
}

// ITU-T H.264 (08/2024), 7.3.2.1.1.1: scaling_list().
fn skip_scaling_list(reader: &mut RBSPBitReader<'_>, entry_count: usize) {
    let mut last_scale: i32 = 8;
    let mut next_scale: i32 = 8;
    for _index in 0..entry_count {
        if next_scale != 0 {
            next_scale = last_scale
                .wrapping_add(reader.read_signed_exp_golomb())
                .wrapping_add(256)
                % 256;
        }
        if next_scale != 0 {
            last_scale = next_scale;
        }
    }
}

// ITU-T H.264 (08/2024), E.1.2: hrd_parameters().
fn skip_hrd_parameters(reader: &mut RBSPBitReader<'_>) {
    let coded_picture_buffer_count = reader.read_unsigned_exp_golomb().wrapping_add(1);
    reader.skip_bits(4); // bit_rate_scale
    reader.skip_bits(4); // cpb_size_scale
    for _index in 0..coded_picture_buffer_count {
        if reader.has_overrun() {
            return;
        }
        reader.read_unsigned_exp_golomb(); // bit_rate_value_minus1
        reader.read_unsigned_exp_golomb(); // cpb_size_value_minus1
        reader.skip_bits(1); // cbr_flag
    }
    reader.skip_bits(5); // initial_cpb_removal_delay_length_minus1
    reader.skip_bits(5); // cpb_removal_delay_length_minus1
    reader.skip_bits(5); // dpb_output_delay_length_minus1
    reader.skip_bits(5); // time_offset_length
}

const MAXIMUM_REORDER_FRAME_COUNT: u8 = 16;

#[derive(Default)]
struct VideoUsabilityInformation {
    cicp: CodingIndependentCodePoints,
    stated_max_reorder_frame_count: Option<u32>,
}

// ITU-T H.264 (08/2024), E.1.1: vui_parameters(), through max_num_reorder_frames.
fn parse_video_usability_information(reader: &mut RBSPBitReader<'_>) -> VideoUsabilityInformation {
    let mut information = VideoUsabilityInformation::default();

    const EXTENDED_SAMPLE_ASPECT_RATIO: u8 = 255;

    let aspect_ratio_info_present_flag = reader.read_bit();
    if aspect_ratio_info_present_flag {
        let aspect_ratio_idc = reader.read_bits::<u8>(8);
        if aspect_ratio_idc == EXTENDED_SAMPLE_ASPECT_RATIO {
            reader.skip_bits(16); // sar_width
            reader.skip_bits(16); // sar_height
        }
    }
    let overscan_info_present_flag = reader.read_bit();
    if overscan_info_present_flag {
        reader.skip_bits(1); // overscan_appropriate_flag
    }
    let video_signal_type_present_flag = reader.read_bit();
    if video_signal_type_present_flag {
        reader.skip_bits(3); // video_format
        let video_full_range_flag = reader.read_bit();
        information.cicp.set_video_full_range_flag(if video_full_range_flag {
            VideoFullRangeFlag::Full
        } else {
            VideoFullRangeFlag::Studio
        });
        let colour_description_present_flag = reader.read_bit();
        if colour_description_present_flag {
            information
                .cicp
                .set_color_primaries(color_primaries_from_code_point(reader.read_bits::<u8>(8).into()));
            information
                .cicp
                .set_transfer_characteristics(transfer_characteristics_from_code_point(
                    reader.read_bits::<u8>(8).into(),
                ));
            information
                .cicp
                .set_matrix_coefficients(matrix_coefficients_from_code_point(reader.read_bits::<u8>(8).into()));
        }
    }
    let chroma_loc_info_present_flag = reader.read_bit();
    if chroma_loc_info_present_flag {
        reader.read_unsigned_exp_golomb(); // chroma_sample_loc_type_top_field
        reader.read_unsigned_exp_golomb(); // chroma_sample_loc_type_bottom_field
    }
    let timing_info_present_flag = reader.read_bit();
    if timing_info_present_flag {
        reader.skip_bits(32); // num_units_in_tick
        reader.skip_bits(32); // time_scale
        reader.skip_bits(1); // fixed_frame_rate_flag
    }

    let has_nal_hrd_parameters = reader.read_bit();
    if has_nal_hrd_parameters {
        skip_hrd_parameters(reader);
    }
    let has_vcl_hrd_parameters = reader.read_bit();
    if has_vcl_hrd_parameters {
        skip_hrd_parameters(reader);
    }
    if has_nal_hrd_parameters || has_vcl_hrd_parameters {
        reader.skip_bits(1); // low_delay_hrd_flag
    }
    reader.skip_bits(1); // pic_struct_present_flag

    let bitstream_restriction_flag = reader.read_bit();
    if !bitstream_restriction_flag {
        return information;
    }
    reader.skip_bits(1); // motion_vectors_over_pic_boundaries_flag
    reader.read_unsigned_exp_golomb(); // max_bytes_per_pic_denom
    reader.read_unsigned_exp_golomb(); // max_bits_per_mb_denom
    reader.read_unsigned_exp_golomb(); // log2_max_mv_length_horizontal
    reader.read_unsigned_exp_golomb(); // log2_max_mv_length_vertical
    information.stated_max_reorder_frame_count = Some(reader.read_unsigned_exp_golomb()); // max_num_reorder_frames
    information
}

fn max_reorder_frame_count_for_level(level_idc: u8, macroblocks_per_frame: u32) -> u8 {
    let max_decoded_picture_buffer_macroblocks: Option<u32> = match level_idc {
        10 => Some(396),
        11 => Some(900),
        12 | 13 | 20 => Some(2376),
        21 => Some(4752),
        22 | 30 => Some(8100),
        31 => Some(18000),
        32 => Some(20480),
        40 | 41 => Some(32768),
        42 => Some(34816),
        50 => Some(110400),
        51 | 52 => Some(184320),
        60..=62 => Some(696320),
        _ => None,
    };

    let Some(max_decoded_picture_buffer_macroblocks) = max_decoded_picture_buffer_macroblocks else {
        return MAXIMUM_REORDER_FRAME_COUNT;
    };
    if macroblocks_per_frame == 0 {
        return MAXIMUM_REORDER_FRAME_COUNT;
    }
    max_decoded_picture_buffer_macroblocks
        .checked_div(macroblocks_per_frame)
        .unwrap()
        .min(u32::from(MAXIMUM_REORDER_FRAME_COUNT)) as u8
}

// Read the NAL unit header byte's fields (H.264, 7.4.1 and Table 7-1).
// ITU-T H.264 (08/2024), Table 7-1: nal_unit_type 1 through 5 carry coded slices.
pub fn is_coded_slice(nal_unit_header: u8) -> bool {
    let nal_unit_type = nal_unit_header & NAL_UNIT_TYPE_MASK;
    (FIRST_CODED_SLICE_NAL_UNIT_TYPE..=LAST_CODED_SLICE_NAL_UNIT_TYPE).contains(&nal_unit_type)
}

// ITU-T H.264 (08/2024), 7.4.1: zero marks a coded slice as part of a non-reference picture.
pub fn nal_ref_idc(nal_unit_header: u8) -> u8 {
    (nal_unit_header & NAL_REF_IDC_MASK) >> NAL_REF_IDC_SHIFT
}

// ITU-T H.264 (08/2024), Table 7-1.
// The HDR metadata a NAL unit carries, if any. The scene peak applies to the picture the NAL unit is part of, and
// the rest to its coded video sequence.
pub fn high_dynamic_range_metadata_of_nal_unit(nal_unit: &[u8]) -> ColorMetadata {
    if nal_unit.len() <= NAL_UNIT_HEADER_SIZE || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0 {
        return ColorMetadata::default();
    }
    if (nal_unit[0] & NAL_UNIT_TYPE_MASK) != SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE {
        return ColorMetadata::default();
    }
    high_dynamic_range_metadata_of_sei_payload(&nal_unit[NAL_UNIT_HEADER_SIZE..])
}

// Only an IDR picture starts a coded video sequence.
pub fn begins_coded_video_sequence(nal_unit_header: u8) -> bool {
    (nal_unit_header & NAL_UNIT_TYPE_MASK) == INSTANTANEOUS_DECODING_REFRESH_NAL_UNIT_TYPE
}

pub fn is_parameter_set(nal_unit_header: u8) -> bool {
    let nal_unit_type = nal_unit_header & NAL_UNIT_TYPE_MASK;
    nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE
        || nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE
        || nal_unit_type == SEQUENCE_PARAMETER_SET_EXTENSION_NAL_UNIT_TYPE
        || nal_unit_type == SUBSET_SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE
}

// Parse the fields needed for parameter-set tracking and output reordering from a complete NAL unit,
// including its header. These do not validate the remaining syntax of the parameter set.
// ITU-T H.264 (08/2024), 7.3.2.1.1: seq_parameter_set_data().
pub fn parse_sequence_parameter_set(nal_unit: &[u8]) -> Option<SequenceParameterSet> {
    if nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0 {
        return None;
    }
    if (nal_unit[0] & NAL_UNIT_TYPE_MASK) != SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE {
        return None;
    }
    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let profile_idc = reader.read_bits::<u8>(8);
    // constraint_set0_flag through constraint_set5_flag, then reserved_zero_2bits, as a configuration record stores
    // them.
    let constraint_set_flags = reader.read_bits::<u8>(8);
    let constraint_set3_flag = (constraint_set_flags & 0x10) != 0;
    let level_idc = reader.read_bits::<u8>(8);
    let seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.264 (08/2024), 7.4.2.1.1: seq_parameter_set_id is in the range 0 to 31.
    if reader.has_overrun() || seq_parameter_set_id > 31 {
        return None;
    }

    // ITU-T H.264 (08/2024), 7.4.2.1.1: absent chroma_format_idc is inferred as 1 (4:2:0), and absent bit depths as 8.
    let mut chroma_format_idc: u32 = 1;
    let mut separate_colour_plane_flag = false;
    let mut bit_depth_luma_minus8: u32 = 0;
    let mut bit_depth_chroma_minus8: u32 = 0;
    if profile_has_chroma_format_fields(profile_idc) {
        chroma_format_idc = reader.read_unsigned_exp_golomb();
        if chroma_format_idc == 3 {
            separate_colour_plane_flag = reader.read_bit();
        }
        bit_depth_luma_minus8 = reader.read_unsigned_exp_golomb();
        bit_depth_chroma_minus8 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1); // qpprime_y_zero_transform_bypass_flag
        let seq_scaling_matrix_present_flag = reader.read_bit();
        if seq_scaling_matrix_present_flag {
            let scaling_list_count = if chroma_format_idc != 3 { 8 } else { 12 };
            for index in 0..scaling_list_count {
                let seq_scaling_list_present_flag = reader.read_bit();
                if seq_scaling_list_present_flag {
                    skip_scaling_list(&mut reader, if index < 6 { 16 } else { 64 });
                }
            }
        }
    }

    reader.read_unsigned_exp_golomb(); // log2_max_frame_num_minus4
    let picture_order_count_type = reader.read_unsigned_exp_golomb();
    if picture_order_count_type == 0 {
        reader.read_unsigned_exp_golomb(); // log2_max_pic_order_cnt_lsb_minus4
    } else if picture_order_count_type == 1 {
        reader.skip_bits(1); // delta_pic_order_always_zero_flag
        reader.read_signed_exp_golomb(); // offset_for_non_ref_pic
        reader.read_signed_exp_golomb(); // offset_for_top_to_bottom_field
        let cycle_length = reader.read_unsigned_exp_golomb();
        for _index in 0..cycle_length {
            if reader.has_overrun() {
                return None;
            }
            reader.read_signed_exp_golomb(); // offset_for_ref_frame
        }
    }

    reader.read_unsigned_exp_golomb(); // max_num_ref_frames
    reader.skip_bits(1); // gaps_in_frame_num_value_allowed_flag
    let width_in_macroblocks = reader.read_unsigned_exp_golomb().wrapping_add(1);
    let height_in_map_units = reader.read_unsigned_exp_golomb().wrapping_add(1);
    let is_frame_only = reader.read_bit();
    if !is_frame_only {
        reader.skip_bits(1); // mb_adaptive_frame_field_flag
    }
    reader.skip_bits(1); // direct_8x8_inference_flag
    let mut frame_crop_left_offset: u32 = 0;
    let mut frame_crop_right_offset: u32 = 0;
    let mut frame_crop_top_offset: u32 = 0;
    let mut frame_crop_bottom_offset: u32 = 0;
    let frame_cropping_flag = reader.read_bit();
    if frame_cropping_flag {
        frame_crop_left_offset = reader.read_unsigned_exp_golomb();
        frame_crop_right_offset = reader.read_unsigned_exp_golomb();
        frame_crop_top_offset = reader.read_unsigned_exp_golomb();
        frame_crop_bottom_offset = reader.read_unsigned_exp_golomb();
    }

    let mut video_usability_information = VideoUsabilityInformation::default();
    let vui_parameters_present_flag = reader.read_bit();
    if vui_parameters_present_flag {
        video_usability_information = parse_video_usability_information(&mut reader);
    }
    let stated_count = video_usability_information.stated_max_reorder_frame_count;

    // ITU-T H.264 (08/2024), 7.4.2.1.1: chroma_format_idc is in 0 to 3, and bit_depth_luma_minus8 and
    // bit_depth_chroma_minus8 in 0 to 6.
    if reader.has_overrun() || chroma_format_idc > 3 || bit_depth_luma_minus8 > 6 || bit_depth_chroma_minus8 > 6 {
        return None;
    }

    // ITU-T H.264 (08/2024), 7.4.2.1.1: The frame is PicWidthInMbs * 16 luma samples wide and FrameHeightInMbs * 16
    // high, where FrameHeightInMbs = (2 - frame_mbs_only_flag) * PicHeightInMapUnits, less the cropping rectangle's
    // offsets in units of CropUnitX and CropUnitY. With ChromaArrayType equal to 0, CropUnitX = 1 and
    // CropUnitY = 2 - frame_mbs_only_flag; otherwise, CropUnitX = SubWidthC and
    // CropUnitY = SubHeightC * (2 - frame_mbs_only_flag).
    let chroma_array_type = if separate_colour_plane_flag {
        0
    } else {
        chroma_format_idc
    };
    let sub_width_c: u64 = if chroma_array_type == 1 || chroma_array_type == 2 {
        2
    } else {
        1
    };
    let sub_height_c: u64 = if chroma_array_type == 1 { 2 } else { 1 };
    let field_factor: u64 = if is_frame_only { 1 } else { 2 };
    let crop_unit_x: u64 = if chroma_array_type == 0 { 1 } else { sub_width_c };
    let crop_unit_y: u64 = (if chroma_array_type == 0 { 1 } else { sub_height_c }).wrapping_mul(field_factor);
    let uncropped_width: u64 = u64::from(width_in_macroblocks).wrapping_mul(16);
    let uncropped_height: u64 = u64::from(height_in_map_units)
        .wrapping_mul(field_factor)
        .wrapping_mul(16);
    let crop_width: u64 =
        crop_unit_x.wrapping_mul(u64::from(frame_crop_left_offset).wrapping_add(u64::from(frame_crop_right_offset)));
    let crop_height: u64 =
        crop_unit_y.wrapping_mul(u64::from(frame_crop_top_offset).wrapping_add(u64::from(frame_crop_bottom_offset)));
    // NB: The size is left unknown, rather than the parameter set rejected, when the cropping is out of range.
    let has_size = crop_width < uncropped_width
        && crop_height < uncropped_height
        && uncropped_width <= u64::from(u32::MAX)
        && uncropped_height <= u64::from(u32::MAX);
    // ITU-T H.264 (08/2024), E.2.1: Infer absent max_num_reorder_frames as zero for these
    // profiles with constraint_set3_flag set, and as MaxDpbFrames otherwise.
    let mut parameter_set = SequenceParameterSet {
        seq_parameter_set_id: seq_parameter_set_id as u8,
        max_num_reorder_frames: 0,
        profile_idc,
        constraint_set_flags,
        level_idc,
        chroma_format_idc: chroma_format_idc as u8,
        bit_depth_luma: bit_depth_luma_minus8.wrapping_add(8) as u8,
        bit_depth_chroma: bit_depth_chroma_minus8.wrapping_add(8) as u8,
        cicp: video_usability_information.cicp,
        width: if has_size {
            uncropped_width.wrapping_sub(crop_width) as u32
        } else {
            0
        },
        height: if has_size {
            uncropped_height.wrapping_sub(crop_height) as u32
        } else {
            0
        },
    };
    if let Some(stated_count) = stated_count {
        parameter_set.max_num_reorder_frames = stated_count.min(u32::from(MAXIMUM_REORDER_FRAME_COUNT)) as u8;
    } else if !(constraint_set3_flag && [44, 86, 100, 110, 122, 244].contains(&profile_idc)) {
        let height_in_macroblocks = height_in_map_units.wrapping_mul(if is_frame_only { 1 } else { 2 });
        parameter_set.max_num_reorder_frames =
            max_reorder_frame_count_for_level(level_idc, width_in_macroblocks.saturating_mul(height_in_macroblocks));
    }
    Some(parameter_set)
}

// ITU-T H.264 (08/2024), 7.3.2.2: pic_parameter_set_rbsp(), through seq_parameter_set_id.
pub fn parse_picture_parameter_set(nal_unit: &[u8]) -> Option<PictureParameterSet> {
    if nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0 {
        return None;
    }
    if (nal_unit[0] & NAL_UNIT_TYPE_MASK) != PICTURE_PARAMETER_SET_NAL_UNIT_TYPE {
        return None;
    }
    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    let seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.264 (08/2024), 7.4.2.2: pic_parameter_set_id is in 0 to 255, seq_parameter_set_id in 0 to 31.
    if reader.has_overrun() || pic_parameter_set_id > 255 || seq_parameter_set_id > 31 {
        return None;
    }
    Some(PictureParameterSet {
        pic_parameter_set_id: pic_parameter_set_id as u8,
        seq_parameter_set_id: seq_parameter_set_id as u8,
    })
}

// The PPS that a coded slice refers to, from its slice header.
// ITU-T H.264 (08/2024), 7.3.3: slice_header(), through pic_parameter_set_id.
pub fn picture_parameter_set_id_of_slice(nal_unit: &[u8]) -> Option<u8> {
    if nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0 {
        return None;
    }
    // Table 7-1: the slices of a non-IDR and an IDR picture, and partition A of a non-IDR one, carry a slice header.
    let nal_unit_type = nal_unit[0] & NAL_UNIT_TYPE_MASK;
    if nal_unit_type != 1 && nal_unit_type != 2 && nal_unit_type != 5 {
        return None;
    }
    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let _ = reader.read_unsigned_exp_golomb(); // first_mb_in_slice
    let _ = reader.read_unsigned_exp_golomb(); // slice_type
    let pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    if reader.has_overrun() || pic_parameter_set_id > 255 {
        return None;
    }
    Some(pic_parameter_set_id as u8)
}

// A configuration record holding the stored parameter sets, for frames whose NAL units each follow a four-byte
// length. There is none until the store holds a PPS along with the SPS it refers to.
// ISO/IEC 14496-15, 5.3.3.1.2: AVCDecoderConfigurationRecord.
pub fn configuration_record_from_parameter_sets(store: &ParameterSetStore) -> Option<Box<[u8]>> {
    // The record counts 31 SPSs and 255 PPSs at most, and gives each a 16-bit length.
    let maximum_sequence_parameter_set_count: usize = 31;
    let maximum_picture_parameter_set_count: usize = 255;
    let fits = |nal_unit: &Vec<u8>| nal_unit.len() <= usize::from(u16::MAX);

    let mut sequence_parameter_sets: Vec<&StoredSPS> = Vec::new();
    let mut sequence_parameter_set_is_in_record = [false; 32];
    for set in store.sequence_parameter_sets() {
        if !fits(&set.nal_unit) || sequence_parameter_sets.len() == maximum_sequence_parameter_set_count {
            continue;
        }
        sequence_parameter_sets.push(set);
        sequence_parameter_set_is_in_record[usize::from(set.parameters.seq_parameter_set_id)] = true;
    }
    // A PPS is only of use alongside the SPS it refers to.
    let mut picture_parameter_sets: Vec<&StoredPPS> = Vec::new();
    for set in store.picture_parameter_sets() {
        let sequence_id = set.parameters.seq_parameter_set_id;
        if fits(&set.nal_unit)
            && picture_parameter_sets.len() < maximum_picture_parameter_set_count
            && sequence_parameter_set_is_in_record[usize::from(sequence_id)]
        {
            picture_parameter_sets.push(set);
        }
    }
    if sequence_parameter_sets.is_empty() || picture_parameter_sets.is_empty() {
        return None;
    }
    // ISO/IEC 14496-15, 5.3.3.1.2: The parameter sets are in ascending order of their IDs.
    sequence_parameter_sets.sort_by_key(|set| set.parameters.seq_parameter_set_id);
    picture_parameter_sets.sort_by_key(|set| set.parameters.pic_parameter_set_id);

    // An SPS's header byte is followed by profile_idc, the constraint flags and level_idc. The record takes the first
    // SPS's profile, the constraint flags that every SPS sets, and the highest level.
    let first = sequence_parameter_sets[0];
    let has_chroma_fields = [100, 110, 122, 144].contains(&first.parameters.profile_idc);
    let mut constraint_flags: u8 = 0xff;
    let mut level: u8 = 0;
    for set in &sequence_parameter_sets {
        constraint_flags &= set.nal_unit[2];
        level = level.max(set.nal_unit[3]);
    }
    let mut record: Vec<u8> = vec![
        1, // configurationVersion
        first.nal_unit[1],
        constraint_flags,
        level,
        0xfc | 3,                                   // reserved, lengthSizeMinusOne
        0xe0 | sequence_parameter_sets.len() as u8, // reserved, numOfSequenceParameterSets
    ];
    let append_parameter_set = |record: &mut Vec<u8>, nal_unit: &[u8]| {
        let size = (nal_unit.len() as u16).to_be_bytes();
        record.extend_from_slice(&size);
        record.extend_from_slice(nal_unit);
    };
    for set in &sequence_parameter_sets {
        append_parameter_set(&mut record, &set.nal_unit);
    }
    record.push(picture_parameter_sets.len() as u8); // numOfPictureParameterSets
    for set in &picture_parameter_sets {
        append_parameter_set(&mut record, &set.nal_unit);
    }
    if has_chroma_fields {
        record.push(0xfc | first.parameters.chroma_format_idc);
        record.push(0xf8 | first.parameters.bit_depth_luma.wrapping_sub(8));
        record.push(0xf8 | first.parameters.bit_depth_chroma.wrapping_sub(8));
        record.push(0); // numOfSequenceParameterSetExt
    }
    Some(record.into_boxed_slice())
}

fn copy_bytes(bytes: &[u8]) -> ErrorOr<Vec<u8>> {
    let mut copy = Vec::new();
    if copy.try_reserve_exact(bytes.len()).is_err() {
        return Err(Error::from_errno(libc::ENOMEM));
    }
    copy.extend_from_slice(bytes);
    Ok(copy)
}

// ITU-T H.264 (08/2024), 7.4.1.2.1: Replace only the matching ID; retain other definitions.
// Append new IDs without removing or reordering entries, so indices survive vector growth.
fn store<Parameters: Copy>(
    entries: &mut Vec<StoredParameterSet<Parameters>>,
    indices: &mut [Option<u16>],
    id: u8,
    parameters: &Parameters,
    nal_unit: &[u8],
) -> ErrorOr<bool> {
    if let Some(index) = indices[usize::from(id)] {
        let stored_data = &mut entries[usize::from(index)];
        if stored_data.nal_unit == nal_unit {
            return Ok(false);
        }
        let bytes = copy_bytes(nal_unit)?;
        stored_data.parameters = *parameters;
        stored_data.nal_unit = bytes;
        return Ok(true);
    }

    let bytes = copy_bytes(nal_unit)?;
    let index = entries.len() as u16;
    if entries.try_reserve(1).is_err() {
        return Err(Error::from_errno(libc::ENOMEM));
    }
    entries.push(StoredParameterSet {
        parameters: *parameters,
        nal_unit: bytes,
    });
    indices[usize::from(id)] = Some(index);
    Ok(true)
}

impl Default for ParameterSetStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ParameterSetStore {
    pub fn new() -> Self {
        Self {
            sequence_indices: [None; 32],
            picture_indices: [None; 256],
            sequence: Vec::new(),
            picture: Vec::new(),
        }
    }

    // Views and pointers must be reacquired after updates, which can grow the backing vectors.
    pub fn sequence_parameter_sets(&self) -> &[StoredSPS] {
        &self.sequence
    }

    pub fn picture_parameter_sets(&self) -> &[StoredPPS] {
        &self.picture
    }

    pub fn sequence_parameter_set(&self, id: u8) -> Option<&StoredSPS> {
        let index = (*self.sequence_indices.get(usize::from(id))?)?;
        Some(&self.sequence[usize::from(index)])
    }

    pub fn picture_parameter_set(&self, id: u8) -> Option<&StoredPPS> {
        let index = self.picture_indices[usize::from(id)]?;
        Some(&self.picture[usize::from(index)])
    }

    // Returns true for each SPS/PPS that defines something the store did not already hold. A repeated
    // definition, another NAL type, all return false. A failed update preserves the existing definition.
    pub fn apply_nal_unit(&mut self, nal_unit: &[u8]) -> ErrorOr<bool> {
        if nal_unit.is_empty() {
            return Err(Error::from_string_literal("Empty H.264 NAL unit"));
        }

        match nal_unit[0] & NAL_UNIT_TYPE_MASK {
            SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE => {
                let Some(parameters) = parse_sequence_parameter_set(nal_unit) else {
                    return Err(Error::from_string_literal("Invalid H.264 sequence parameter set"));
                };
                store(
                    &mut self.sequence,
                    &mut self.sequence_indices,
                    parameters.seq_parameter_set_id,
                    &parameters,
                    nal_unit,
                )
            }
            PICTURE_PARAMETER_SET_NAL_UNIT_TYPE => {
                let Some(parameters) = parse_picture_parameter_set(nal_unit) else {
                    return Err(Error::from_string_literal("Invalid H.264 picture parameter set"));
                };
                store(
                    &mut self.picture,
                    &mut self.picture_indices,
                    parameters.pic_parameter_set_id,
                    &parameters,
                    nal_unit,
                )
            }
            _ => Ok(false),
        }
    }
}

pub fn parse_parameter_sets_from_configuration_record(record: &[u8]) -> Option<ParameterSets<'_>> {
    let mut reader = BitReader::new(record);
    let configuration_version = reader.read_bits::<u8>(8);
    if configuration_version != 1 {
        return None;
    }

    reader.skip_bits(8); // AVCProfileIndication
    reader.skip_bits(8); // profile_compatibility
    reader.skip_bits(8); // AVCLevelIndication
    reader.skip_bits(6); // Reserved

    let mut parameter_sets = ParameterSets {
        nal_unit_length_size: reader.read_bits::<u8>(2).wrapping_add(1),
        ..Default::default()
    };
    // ISO/IEC 14496-15 does not define a three-byte length prefix.
    if parameter_sets.nal_unit_length_size == 3 {
        return None;
    }
    reader.skip_bits(3); // Reserved

    let sequence_parameter_set_count = reader.read_bits::<u8>(5);
    if reader.has_overrun() {
        return None;
    }

    assert!(reader.bit_position().is_multiple_of(8));
    let mut remaining_data = &record[reader.bit_position() / 8..];

    fn read_into<'a>(remaining_data: &mut &'a [u8], sets: &mut Vec<&'a [u8]>, count: u8, nal_unit_type: u8) -> bool {
        let mut iterator = NALUnitIterator::new(remaining_data, CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE);
        for _index in 0..count {
            let Some(nal_unit) = iterator.next() else {
                return false;
            };
            if (nal_unit[0] & NAL_UNIT_TYPE_MASK) == nal_unit_type {
                sets.push(nal_unit);
            }
        }
        *remaining_data = iterator.remaining_data();
        true
    }

    if !read_into(
        &mut remaining_data,
        &mut parameter_sets.sequence,
        sequence_parameter_set_count,
        SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE,
    ) {
        return None;
    }

    // A record may end after its sequence parameter sets, but a stated count of picture sets has to be readable.
    if !remaining_data.is_empty() {
        let picture_parameter_set_count = remaining_data[0];
        remaining_data = &remaining_data[1..];
        if !read_into(
            &mut remaining_data,
            &mut parameter_sets.picture,
            picture_parameter_set_count,
            PICTURE_PARAMETER_SET_NAL_UNIT_TYPE,
        ) {
            return None;
        }
    }

    Some(parameter_sets)
}

// profile_idc 66, Baseline and Constrained Baseline.
#[rustfmt::skip]
const BASELINE_CONFIGURATION_RECORD: [u8; 42] = [
    0x01, 0x42, 0xc0, 0x28, 0xff, 0xe1, 0x00, 0x1a, 0x67, 0x42, 0xc0, 0x28, 0xd9, 0x00, 0x78, 0x02, 0x27, 0xe5,
    0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x60, 0xc9, 0x20, 0x01, 0x00,
    0x05, 0x68, 0xcb, 0x83, 0xcb, 0x20,
];

// profile_idc 77, Main.
#[rustfmt::skip]
const MAIN_CONFIGURATION_RECORD: [u8; 42] = [
    0x01, 0x4d, 0x40, 0x28, 0xff, 0xe1, 0x00, 0x1a, 0x67, 0x4d, 0x40, 0x28, 0xec, 0xa0, 0x3c, 0x01, 0x13, 0xf2,
    0xe0, 0x22, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x64, 0x1e, 0x30, 0x63, 0x2c, 0x01, 0x00,
    0x05, 0x68, 0xeb, 0xe3, 0xcb, 0x20,
];

// profile_idc 100, High.
#[rustfmt::skip]
const HIGH_CONFIGURATION_RECORD: [u8; 48] = [
    0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1b, 0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27,
    0xe5, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x60, 0xc6, 0x58, 0x01,
    0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd, 0xf8, 0xf8, 0x00,
];

// profile_idc 110, High 10.
#[rustfmt::skip]
const HIGH_10_CONFIGURATION_RECORD: [u8; 48] = [
    0x01, 0x6e, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1b, 0x67, 0x6e, 0x00, 0x28, 0xa6, 0xcd, 0x94, 0x07, 0x80, 0x22,
    0x7e, 0x5c, 0x04, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x0c, 0x83, 0xc6, 0x0c, 0x65, 0x80, 0x01,
    0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd, 0xfa, 0xfa, 0x00,
];

// profile_idc 122, High 4:2:2.
#[rustfmt::skip]
const HIGH_4_2_2_CONFIGURATION_RECORD: [u8; 49] = [
    0x01, 0x7a, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1c, 0x67, 0x7a, 0x00, 0x28, 0xb6, 0xcd, 0x94, 0x07, 0x80, 0x22,
    0x7e, 0x27, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x83, 0x19, 0x60,
    0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfe, 0xfa, 0xfa, 0x00,
];

// profile_idc 244, High 4:4:4 Predictive.
#[rustfmt::skip]
const HIGH_4_4_4_CONFIGURATION_RECORD: [u8; 49] = [
    0x01, 0xf4, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1c, 0x67, 0xf4, 0x00, 0x28, 0x90, 0xd9, 0xb2, 0x80, 0xf0, 0x04,
    0x4f, 0xc4, 0xe0, 0x22, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x64, 0x1e, 0x30, 0x63, 0x2c,
    0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xc4, 0x48, 0x44, 0xff, 0xfa, 0xfa, 0x00,
];

// ITU-T H.264 (08/2024), 7.3.2.1.1: the SPS syntax depends on profile_idc only through whether the chroma format
// fields are present, so a captured record stands in for any profile with the same presence once its profile is
// rewritten, in both the record header and the SPS.
const fn record_with_profile<const N: usize>(
    mut record: [u8; N],
    profile_idc: u8,
    constraint_set_flags: u8,
) -> [u8; N] {
    record[1] = profile_idc;
    record[2] = constraint_set_flags;
    record[9] = profile_idc;
    record[10] = constraint_set_flags;
    record
}

// profile_idc 88, Extended (A.2.3).
const EXTENDED_CONFIGURATION_RECORD: [u8; 42] = record_with_profile(MAIN_CONFIGURATION_RECORD, 88, 0);

// profile_idc 44, CAVLC 4:4:4 Intra (A.2.11), which 7.4.2.1.1 requires to set constraint_set3_flag.
const CAVLC_4_4_4_INTRA_CONFIGURATION_RECORD: [u8; 49] = record_with_profile(HIGH_4_4_4_CONFIGURATION_RECORD, 44, 0x10);

// profile_idc 83, Scalable Baseline (F.10.1.1).
const SCALABLE_BASELINE_CONFIGURATION_RECORD: [u8; 48] = record_with_profile(HIGH_CONFIGURATION_RECORD, 83, 0);

// profile_idc 86, Scalable High (F.10.1.2).
const SCALABLE_HIGH_CONFIGURATION_RECORD: [u8; 48] = record_with_profile(HIGH_CONFIGURATION_RECORD, 86, 0);

// profile_idc 118, Multiview High (G.10.1.1).
const MULTIVIEW_HIGH_CONFIGURATION_RECORD: [u8; 48] = record_with_profile(HIGH_CONFIGURATION_RECORD, 118, 0);

// profile_idc 128, Stereo High (G.10.1.2).
const STEREO_HIGH_CONFIGURATION_RECORD: [u8; 48] = record_with_profile(HIGH_CONFIGURATION_RECORD, 128, 0);

// A configuration record standing in for streams carrying this profile, so that a platform decoder can be
// asked what it supports before any stream has arrived.
// The constraint flags are needed because a stream may state that it also obeys a profile we do hold one for.
pub fn representative_configuration_record_for_profile(profile: Profile) -> &'static [u8] {
    match profile {
        Profile::Baseline => &BASELINE_CONFIGURATION_RECORD,
        Profile::Main => &MAIN_CONFIGURATION_RECORD,
        Profile::Extended => &EXTENDED_CONFIGURATION_RECORD,
        Profile::High => &HIGH_CONFIGURATION_RECORD,
        Profile::High10 => &HIGH_10_CONFIGURATION_RECORD,
        Profile::High422 => &HIGH_4_2_2_CONFIGURATION_RECORD,
        Profile::High444 => &HIGH_4_4_4_CONFIGURATION_RECORD,
        Profile::CAVLC444Intra => &CAVLC_4_4_4_INTRA_CONFIGURATION_RECORD,
        Profile::ScalableBaseline => &SCALABLE_BASELINE_CONFIGURATION_RECORD,
        Profile::ScalableHigh => &SCALABLE_HIGH_CONFIGURATION_RECORD,
        Profile::MultiviewHigh => &MULTIVIEW_HIGH_CONFIGURATION_RECORD,
        Profile::StereoHigh => &STEREO_HIGH_CONFIGURATION_RECORD,
    }
}

// Parameters that resolve to this profile and nothing more, for keying answers that depend only on it.
pub fn canonical_parameters_for_profile(profile: Profile) -> Parameters {
    let profile_idc: u8 = match profile {
        Profile::Baseline => 66,
        Profile::Main => 77,
        Profile::Extended => 88,
        Profile::High => 100,
        Profile::High10 => 110,
        Profile::High422 => 122,
        Profile::High444 => 244,
        Profile::CAVLC444Intra => 44,
        Profile::ScalableBaseline => 83,
        Profile::ScalableHigh => 86,
        Profile::MultiviewHigh => 118,
        Profile::StereoHigh => 128,
    };
    Parameters {
        profile_idc,
        constraint_set_flags: 0,
        level_idc: 0,
    }
}

#[cfg(test)]
pub(crate) mod tests;

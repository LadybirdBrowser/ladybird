/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::{BitReader, ReadBits};
use crate::codecs::codec_string::next_is_any_of;
use crate::codecs::dolby_vision::dolby_vision_maximum_scene_luminance;
use crate::codecs::nal_unit::{CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE, NALUnitIterator};
use crate::codecs::rbsp_bit_reader::RBSPBitReader;
use crate::codecs::supplemental_enhancement_information::{
    alpha_type_of_sei_payload, high_dynamic_range_metadata_of_sei_payload,
};
use crate::coded_frame::CodedFrame;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, VideoFullRangeFlag, color_primaries_from_code_point,
    matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::AlphaType;
use ak::error::{Error, ErrorOr};
use ak::{GenericLexer, parse_ascii_digits};

// https://mp4ra.org/registered-types/object-types
pub const OBJECT_TYPE_INDICATION: u8 = 0x23;

// ITU-T H.265 (07/2024), Annex A, limited to the profiles a representative record was captured for. The range
// extensions profiles share one profile_idc and are told apart by the bit depth and chroma format they allow.
#[allow(non_camel_case_types)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Profile {
    Main,
    Main10,
    Main12,
    Main422_10,
    Main422_12,
    Main444,
    Main444_10,
    Main444_12,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Parameters {
    pub constraint_indicator_flags: [u8; 6],
    pub profile_compatibility_flags: u32,
    pub profile_space: u8,
    pub profile_idc: u8,
    pub level_idc: u8,
    pub tier_flag: bool,
}

pub fn parse_codec_parameters(lexer: &mut GenericLexer<'_, u8>) -> Option<Parameters> {
    if !lexer.consume_specific(b'.') {
        return None;
    }

    let mut parameters = Parameters::default();
    if next_is_any_of(lexer, b"ABC") {
        let profile_space = lexer.consume().expect("the lexer is not at its end");
        parameters.profile_space = profile_space.wrapping_sub(b'A').wrapping_add(1);
    }

    let profile_idc = lexer.consume_while(|character| character.is_ascii_digit());
    if profile_idc.is_empty() || profile_idc.len() > 2 {
        return None;
    }
    let maybe_profile_idc = parse_ascii_digits::<u8>(profile_idc, 10)?;
    if maybe_profile_idc > 31 {
        return None;
    }
    parameters.profile_idc = maybe_profile_idc;

    if !lexer.consume_specific(b'.') {
        return None;
    }

    let profile_compatibility_flags = lexer.consume_while(|character| character.is_ascii_hexdigit());
    if profile_compatibility_flags.is_empty() || profile_compatibility_flags.len() > 8 {
        return None;
    }
    let maybe_profile_compatibility_flags = parse_ascii_digits::<u32>(profile_compatibility_flags, 16)?;
    parameters.profile_compatibility_flags = maybe_profile_compatibility_flags;

    if !lexer.consume_specific(b'.') {
        return None;
    }

    if !next_is_any_of(lexer, b"LH") {
        return None;
    }
    parameters.tier_flag = lexer.consume() == Some(b'H');

    let level_idc = lexer.consume_while(|character| character.is_ascii_digit());
    if level_idc.is_empty() || level_idc.len() > 3 {
        return None;
    }
    let maybe_level_idc = parse_ascii_digits::<u8>(level_idc, 10)?;
    parameters.level_idc = maybe_level_idc;

    let mut index: usize = 0;
    while lexer.consume_specific(b'.') {
        if index == parameters.constraint_indicator_flags.len() {
            return None;
        }
        let digits = lexer.consume_while(|character| character.is_ascii_hexdigit());
        if digits.is_empty() || digits.len() > 2 {
            return None;
        }
        let flag = parse_ascii_digits::<u8>(digits, 16)?;
        parameters.constraint_indicator_flags[index] = flag;
        index = index.wrapping_add(1);
    }

    if !lexer.is_eof() {
        return None;
    }
    Some(parameters)
}

// Parameters holds the flags indexed by profile, where general_profile_compatibility_flag[i] is bit i.
fn reverse_profile_compatibility_flag_bits(flags: u32) -> u32 {
    flags.reverse_bits()
}

// ITU-T H.265 (07/2024), 7.3.3: the general part of profile_tier_level(), which a configuration record stores the same
// way.
fn read_general_profile_tier_level<Reader: ReadBits>(reader: &mut Reader) -> Parameters {
    let mut parameters = Parameters {
        profile_space: reader.read_bits::<u8>(2),
        ..Default::default()
    };
    parameters.tier_flag = reader.read_bit();
    parameters.profile_idc = reader.read_bits::<u8>(5);
    parameters.profile_compatibility_flags = reverse_profile_compatibility_flag_bits(reader.read_bits::<u32>(32));
    for constraint_indicator_flag in &mut parameters.constraint_indicator_flags {
        *constraint_indicator_flag = reader.read_bits::<u8>(8);
    }
    parameters.level_idc = reader.read_bits::<u8>(8);
    parameters
}

pub fn parse_configuration_record(record: &[u8]) -> Option<Parameters> {
    let mut reader = BitReader::new(record);

    let version = reader.read_bits::<u8>(8);
    if version != 1 {
        return None;
    }

    let parameters = read_general_profile_tier_level(&mut reader);

    if reader.has_overrun() {
        return None;
    }
    Some(parameters)
}

// The parameter sets a decoder is configured from. They are views into the configuration record they were read
// from, so they live only as long as it does. Any of the collections may be empty.
#[derive(Clone, Debug)]
pub struct ParameterSets<'a> {
    pub video: Vec<&'a [u8]>,
    pub sequence: Vec<&'a [u8]>,
    pub picture: Vec<&'a [u8]>,
    // Sequence and picture parameter sets with a nonzero nuh_layer_id.
    pub enhancement_layer: Vec<&'a [u8]>,
    pub supplemental_enhancement_information: Vec<&'a [u8]>,
    pub nal_unit_length_size: u8,
}

impl Default for ParameterSets<'_> {
    fn default() -> Self {
        Self {
            video: Vec::new(),
            sequence: Vec::new(),
            picture: Vec::new(),
            enhancement_layer: Vec::new(),
            supplemental_enhancement_information: Vec::new(),
            nal_unit_length_size: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NALUnitHeader {
    pub nal_unit_type: u8,
    pub nuh_layer_id: u8,
    pub temporal_id: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoParameterSet {
    pub vps_video_parameter_set_id: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SequenceParameterSet {
    pub parameters: Parameters,
    pub sps_seq_parameter_set_id: u8,
    pub sps_video_parameter_set_id: u8,
    pub sps_max_sub_layers_minus1: u8,
    pub sps_temporal_id_nesting_flag: bool,
    pub sps_max_num_reorder_pics: u8,
    pub chroma_format_idc: u8,
    pub bit_depth_luma: u8,
    pub bit_depth_chroma: u8,
    pub pic_width_in_luma_samples: u32,
    pub pic_height_in_luma_samples: u32,
    // The size within the conformance window, or zero when the window is out of range.
    pub width: u32,
    pub height: u32,
    pub cicp: CodingIndependentCodePoints,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PictureParameterSet {
    pub pps_pic_parameter_set_id: u8,
    pub pps_seq_parameter_set_id: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredParameterSet<Parameters> {
    pub parameters: Parameters,
    pub nal_unit: Vec<u8>,
}

pub type StoredVPS = StoredParameterSet<VideoParameterSet>;
pub type StoredSPS = StoredParameterSet<SequenceParameterSet>;
pub type StoredPPS = StoredParameterSet<PictureParameterSet>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredEnhancementLayerSet {
    pub nal_unit_type: u8,
    pub nuh_layer_id: u8,
    pub id: u8,
    pub nal_unit: Vec<u8>,
}

// Latest definitions by ID, independently of which parameter sets are active (H.265, 7.4.2.4.1).
#[derive(Clone, Debug)]
pub struct ParameterSetStore {
    // ITU-T H.265 (07/2024), 7.4.3.1, 7.4.3.2.1 and 7.4.3.3.1: 16 VPS IDs, 16 SPS IDs and 64 PPS IDs.
    video_indices: [Option<u16>; 16],
    sequence_indices: [Option<u16>; 16],
    picture_indices: [Option<u16>; 64],
    video: Vec<StoredVPS>,
    sequence: Vec<StoredSPS>,
    picture: Vec<StoredPPS>,
    enhancement_layer: Vec<StoredEnhancementLayerSet>,
}

const NAL_UNIT_HEADER_SIZE: usize = 2;
const VIDEO_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 32;
const SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 33;
const PICTURE_PARAMETER_SET_NAL_UNIT_TYPE: u8 = 34;
const LAST_CODED_SLICE_NAL_UNIT_TYPE: u8 = 31;
const FIRST_IRAP_NAL_UNIT_TYPE: u8 = 16;
const LAST_IRAP_NAL_UNIT_TYPE: u8 = 23;
const FIRST_RASL_NAL_UNIT_TYPE: u8 = 8;
const LAST_RASL_NAL_UNIT_TYPE: u8 = 9;
const FIRST_BLA_NAL_UNIT_TYPE: u8 = 16;
const LAST_BLA_NAL_UNIT_TYPE: u8 = 18;
const CRA_NAL_UNIT_TYPE: u8 = 21;
const LAST_IDR_NAL_UNIT_TYPE: u8 = 20;
const END_OF_SEQUENCE_NAL_UNIT_TYPE: u8 = 36;
const END_OF_BITSTREAM_NAL_UNIT_TYPE: u8 = 37;
const PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE: u8 = 39;
// Dolby Vision puts its RPUs in the first of the unspecified NAL unit types.
const DOLBY_VISION_REFERENCE_PROCESSING_UNIT_NAL_UNIT_TYPE: u8 = 62;
const MAXIMUM_REORDER_FRAME_COUNT: u8 = 16;

// Unlike H.264's single byte, an H.265 NAL unit header is two, so it cannot be read from the first byte alone.
// ITU-T H.265 (07/2024), 7.3.1.2: nal_unit_header().
pub fn parse_nal_unit_header(nal_unit: &[u8]) -> Option<NALUnitHeader> {
    if nal_unit.len() < NAL_UNIT_HEADER_SIZE {
        return None;
    }
    let forbidden_zero_bit = (nal_unit[0] & 0x80) != 0;
    if forbidden_zero_bit {
        return None;
    }
    let temporal_id_plus1 = nal_unit[1] & 0x07;
    // ITU-T H.265 (07/2024), 7.4.2.2: nuh_temporal_id_plus1 shall not be equal to 0.
    if temporal_id_plus1 == 0 {
        return None;
    }

    Some(NALUnitHeader {
        nal_unit_type: (nal_unit[0] >> 1) & 0x3f,
        nuh_layer_id: ((nal_unit[0] & 0x01) << 5) | (nal_unit[1] >> 3),
        temporal_id: temporal_id_plus1.wrapping_sub(1),
    })
}

// ITU-T H.265 (07/2024), Table 7-1: nal_unit_type 0 through 31 carry coded slice segments.
pub fn is_coded_slice(header: &NALUnitHeader) -> bool {
    header.nal_unit_type <= LAST_CODED_SLICE_NAL_UNIT_TYPE
}

// ITU-T H.265 (07/2024), 7.4.2.2: the even types below the IRAP range are the sub-layer non-reference pictures.
pub fn is_sub_layer_non_reference(header: &NALUnitHeader) -> bool {
    header.nal_unit_type < FIRST_IRAP_NAL_UNIT_TYPE && header.nal_unit_type.is_multiple_of(2)
}

// ITU-T H.265 (07/2024), Table 7-1.
pub fn is_parameter_set(header: &NALUnitHeader) -> bool {
    header.nal_unit_type >= VIDEO_PARAMETER_SET_NAL_UNIT_TYPE
        && header.nal_unit_type <= PICTURE_PARAMETER_SET_NAL_UNIT_TYPE
}

// ITU-T H.265 (07/2024), 3.73: every VCL NAL unit of an IRAP picture is in the range BLA_W_LP to RSV_IRAP_VCL23.
pub fn is_random_access_point(header: &NALUnitHeader) -> bool {
    header.nal_unit_type >= FIRST_IRAP_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_IRAP_NAL_UNIT_TYPE
}

// ITU-T H.265 (07/2024), 3.126: every VCL NAL unit of a RASL picture is one of these two types.
pub fn is_random_access_skipped_leading(header: &NALUnitHeader) -> bool {
    header.nal_unit_type >= FIRST_RASL_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_RASL_NAL_UNIT_TYPE
}

// ITU-T H.265 (07/2024), 3.126: all RASL pictures are leading pictures of an associated BLA or CRA picture.
pub fn has_random_access_skipped_leading_pictures(header: &NALUnitHeader) -> bool {
    let is_broken_link_access =
        header.nal_unit_type >= FIRST_BLA_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_BLA_NAL_UNIT_TYPE;
    is_broken_link_access || header.nal_unit_type == CRA_NAL_UNIT_TYPE
}

fn high_dynamic_range_metadata_of_dolby_vision_nal_unit(nal_unit: &[u8]) -> ColorMetadata {
    let mut rpu: Vec<u8> = Vec::new();
    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    while reader.remaining_byte_count() > 0 {
        let byte = reader.read_bits::<u8>(8);
        if reader.has_overrun() {
            break;
        }
        if rpu.try_reserve(1).is_err() {
            return ColorMetadata::default();
        }
        rpu.push(byte);
    }

    ColorMetadata {
        maximum_scene_luminance: dolby_vision_maximum_scene_luminance(&rpu),
        ..ColorMetadata::default()
    }
}

// IDR and BLA pictures always start a coded video sequence. A CRA picture only starts one at the start of the
// bitstream or after an end of sequence, which its header cannot tell.
// ITU-T H.265 (07/2024), Table 7-1: BLA_W_LP through IDR_N_LP.
pub fn begins_coded_video_sequence(header: &NALUnitHeader) -> bool {
    header.nuh_layer_id == 0
        && header.nal_unit_type >= FIRST_BLA_NAL_UNIT_TYPE
        && header.nal_unit_type <= LAST_IDR_NAL_UNIT_TYPE
}

// The picture after an end of sequence or end of bitstream NAL unit starts a coded video sequence, whatever its type.
pub fn ends_coded_video_sequence(header: &NALUnitHeader) -> bool {
    header.nal_unit_type == END_OF_SEQUENCE_NAL_UNIT_TYPE || header.nal_unit_type == END_OF_BITSTREAM_NAL_UNIT_TYPE
}

// The HDR metadata a base layer NAL unit carries, if any. The scene peak applies to the picture the NAL unit is part
// of, and the rest to its coded video sequence.
pub fn high_dynamic_range_metadata_of_nal_unit(nal_unit: &[u8]) -> ColorMetadata {
    let header = parse_nal_unit_header(nal_unit);
    let Some(header) = header.filter(|header| header.nuh_layer_id == 0) else {
        return ColorMetadata::default();
    };
    if header.nal_unit_type == PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE {
        return high_dynamic_range_metadata_of_sei_payload(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    }
    if header.nal_unit_type == DOLBY_VISION_REFERENCE_PROCESSING_UNIT_NAL_UNIT_TYPE {
        return high_dynamic_range_metadata_of_dolby_vision_nal_unit(nal_unit);
    }
    ColorMetadata::default()
}

// ITU-T H.265 (07/2024), 7.3.2.1: vps_max_layers_minus1 is the six bits after the two flags that follow the set's ID,
// which puts it across the first two bytes of the payload. 7.4.2.2: nuh_temporal_id_plus1 is never 0, so neither
// byte can need an emulation prevention byte.
const VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET: usize = NAL_UNIT_HEADER_SIZE;
const LAYER_COUNT_MASK_IN_FIRST_BYTE: u8 = 0x03;
const LAYER_COUNT_MASK_IN_SECOND_BYTE: u8 = 0xf0;

pub fn video_parameter_set_declares_enhancement_layers(nal_unit: &[u8]) -> bool {
    let header = parse_nal_unit_header(nal_unit);
    if header.is_none_or(|header| header.nal_unit_type != VIDEO_PARAMETER_SET_NAL_UNIT_TYPE) {
        return false;
    }
    if nal_unit.len() < VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 2 {
        return false;
    }
    let first_byte = nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET];
    let second_byte = nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 1];
    (first_byte & LAYER_COUNT_MASK_IN_FIRST_BYTE) != 0 || (second_byte & LAYER_COUNT_MASK_IN_SECOND_BYTE) != 0
}

// Makes a video parameter set declare the base layer alone. Only vps_max_layers_minus1 changes.
pub fn restrict_video_parameter_set_to_base_layer(nal_unit: &mut [u8]) {
    if !video_parameter_set_declares_enhancement_layers(nal_unit) {
        return;
    }
    nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET] &= !LAYER_COUNT_MASK_IN_FIRST_BYTE;
    nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 1] &= !LAYER_COUNT_MASK_IN_SECOND_BYTE;
}

// The offset of a NAL unit that an iterator gave from the data it iterated over.
fn offset_within(nal_unit: &[u8], data: &[u8]) -> usize {
    (nal_unit.as_ptr() as usize).wrapping_sub(data.as_ptr() as usize)
}

pub struct BaseLayerRestriction {
    nal_unit_length_size: u8,
}

impl Default for BaseLayerRestriction {
    fn default() -> Self {
        Self {
            nal_unit_length_size: 4,
        }
    }
}

fn restricted_frame_data(frame_data: &[u8], nal_unit_length_size: u8) -> ErrorOr<Option<Vec<u8>>> {
    let mut restricted_data: Option<Vec<u8>> = None;
    for nal_unit in NALUnitIterator::new(frame_data, nal_unit_length_size) {
        if !video_parameter_set_declares_enhancement_layers(nal_unit) {
            continue;
        }
        if restricted_data.is_none() {
            restricted_data = Some(copy_bytes(frame_data)?);
        }
        let offset = offset_within(nal_unit, frame_data);
        restrict_video_parameter_set_to_base_layer(
            &mut restricted_data.as_mut().unwrap()[offset..offset.wrapping_add(nal_unit.len())],
        );
    }
    Ok(restricted_data)
}

impl BaseLayerRestriction {
    // Empty if no video parameter set needs restricting.
    pub fn restricted_configuration(&mut self, configuration_record: &[u8]) -> ErrorOr<Option<Vec<u8>>> {
        let Some(sets) = parse_parameter_sets_from_configuration_record(configuration_record) else {
            return Ok(None);
        };
        self.nal_unit_length_size = sets.nal_unit_length_size;
        if !sets
            .video
            .iter()
            .any(|nal_unit| video_parameter_set_declares_enhancement_layers(nal_unit))
        {
            return Ok(None);
        }
        let mut restricted_record = copy_bytes(configuration_record)?;
        for nal_unit in &sets.video {
            let offset = offset_within(nal_unit, configuration_record);
            restrict_video_parameter_set_to_base_layer(
                &mut restricted_record[offset..offset.wrapping_add(nal_unit.len())],
            );
        }
        Ok(Some(restricted_record))
    }

    // Empty if no video parameter set in the frame's data or the configuration it brings needs restricting.
    pub fn restricted_frame(&mut self, frame: &CodedFrame) -> ErrorOr<Option<CodedFrame>> {
        let mut configuration = frame.new_codec_configuration();
        let mut restricted_configuration = None;
        if let Some(configuration) = configuration {
            restricted_configuration = self.restricted_configuration(configuration)?;
        }
        let restricted_data = restricted_frame_data(frame.data(), self.nal_unit_length_size)?;
        if restricted_configuration.is_none() && restricted_data.is_none() {
            return Ok(None);
        }

        let mut data = frame.data();
        if let Some(restricted_data) = &restricted_data {
            data = restricted_data;
        }
        if let Some(restricted_configuration) = &restricted_configuration {
            configuration = Some(restricted_configuration);
        }
        let mut new_codec_configuration = None;
        if let Some(configuration) = configuration {
            new_codec_configuration = Some(copy_bytes(configuration)?.into_boxed_slice());
        }
        Ok(Some(frame.with_data(
            copy_bytes(data)?.into_boxed_slice(),
            new_codec_configuration,
        )))
    }
}

pub fn alpha_type_of_nal_unit(nal_unit: &[u8]) -> Option<AlphaType> {
    let header = parse_nal_unit_header(nal_unit);
    if header.is_none_or(|header| header.nal_unit_type != PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE) {
        return None;
    }
    alpha_type_of_sei_payload(&nal_unit[NAL_UNIT_HEADER_SIZE..])
}

// ITU-T H.265 (07/2024), 7.3.3: the spec notes that the constraint flag branches do not affect the structure's
// width, so reaching what follows the general part only takes counting bits.
fn skip_sub_layer_profile_tier_levels(reader: &mut RBSPBitReader<'_>, max_sub_layers_minus1: u8) {
    const SUB_LAYER_PROFILE_BIT_COUNT: usize = 88;
    const SUB_LAYER_LEVEL_BIT_COUNT: usize = 8;

    if max_sub_layers_minus1 == 0 {
        return;
    }

    let mut profile_present = [false; 7];
    let mut level_present = [false; 7];
    for index in 0..usize::from(max_sub_layers_minus1) {
        profile_present[index] = reader.read_bit();
        level_present[index] = reader.read_bit();
    }
    // reserved_zero_2bits
    reader.skip_bits(2usize.wrapping_mul(8usize.wrapping_sub(usize::from(max_sub_layers_minus1))));

    for index in 0..usize::from(max_sub_layers_minus1) {
        if profile_present[index] {
            reader.skip_bits(SUB_LAYER_PROFILE_BIT_COUNT);
        }
        if level_present[index] {
            reader.skip_bits(SUB_LAYER_LEVEL_BIT_COUNT);
        }
    }
}

// ITU-T H.265 (07/2024), 7.3.2.1: video_parameter_set_rbsp(), whose first element is all we track.
pub fn parse_video_parameter_set(nal_unit: &[u8]) -> Option<VideoParameterSet> {
    let header = parse_nal_unit_header(nal_unit)?;
    if header.nal_unit_type != VIDEO_PARAMETER_SET_NAL_UNIT_TYPE {
        return None;
    }

    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let vps_video_parameter_set_id = reader.read_bits::<u8>(4);
    if reader.has_overrun() {
        return None;
    }
    Some(VideoParameterSet {
        vps_video_parameter_set_id,
    })
}

// ITU-T H.265 (07/2024), 7.3.4: scaling_list_data()
fn skip_scaling_list_data(reader: &mut RBSPBitReader<'_>) {
    for size_id in 0u32..4 {
        let mut matrix_id: u32 = 0;
        while matrix_id < 6 {
            let scaling_list_pred_mode_flag = reader.read_bit();
            if !scaling_list_pred_mode_flag {
                reader.read_unsigned_exp_golomb(); // scaling_list_pred_matrix_id_delta
                matrix_id = matrix_id.wrapping_add(if size_id == 3 { 3 } else { 1 });
                continue;
            }
            let coefficient_count = 64u32.min(1u32 << 4u32.wrapping_add(size_id << 1));
            if size_id > 1 {
                reader.read_signed_exp_golomb(); // scaling_list_dc_coef_minus8
            }
            for _index in 0..coefficient_count {
                reader.read_signed_exp_golomb(); // scaling_list_delta_coef
            }
            matrix_id = matrix_id.wrapping_add(if size_id == 3 { 3 } else { 1 });
        }
    }
}

const MAXIMUM_SHORT_TERM_REFERENCE_PICTURE_SET_COUNT: u32 = 64;
const MAXIMUM_DECODED_PICTURE_BUFFER_SIZE: u32 = 16;

#[derive(Default)]
struct ShortTermReferencePictureSet {
    negative_picture_order_count_deltas: Vec<i32>,
    positive_picture_order_count_deltas: Vec<i32>,
}

// ITU-T H.265 (07/2024), 7.3.7: st_ref_pic_set(stRpsIdx), as it appears in a sequence parameter set.
// Only the picture order count deltas are kept, since a later set can be predicted from them.
fn parse_short_term_reference_picture_set(
    reader: &mut RBSPBitReader<'_>,
    previous_sets: &[ShortTermReferencePictureSet],
) -> Option<ShortTermReferencePictureSet> {
    let mut result = ShortTermReferencePictureSet::default();

    let inter_ref_pic_set_prediction_flag = !previous_sets.is_empty() && reader.read_bit();
    if inter_ref_pic_set_prediction_flag {
        let delta_rps_sign = reader.read_bit();
        let abs_delta_rps_minus1 = reader.read_unsigned_exp_golomb();
        // ITU-T H.265 (07/2024), 7.4.8: abs_delta_rps_minus1 is in 0 to 2^15 - 1.
        if reader.has_overrun() || abs_delta_rps_minus1 > 0x7FFF {
            return None;
        }
        // In a sequence parameter set, delta_idx_minus1 is absent and inferred to be 0, so the set predicts from the
        // one before it.
        let reference = previous_sets.last().unwrap();
        let delta_rps = 1i32
            .wrapping_sub(2i32.wrapping_mul(i32::from(delta_rps_sign)))
            .wrapping_mul(abs_delta_rps_minus1.wrapping_add(1) as i32);

        let reference_negative_count = reference.negative_picture_order_count_deltas.len();
        let reference_positive_count = reference.positive_picture_order_count_deltas.len();
        let reference_delta_count = reference_negative_count.wrapping_add(reference_positive_count);
        let mut use_delta_flags: Vec<bool> = Vec::new();
        for _j in 0..=reference_delta_count {
            let used_by_curr_pic_flag = reader.read_bit();
            // When use_delta_flag[ j ] is not present, its value is inferred to be equal to 1.
            let use_delta_flag = used_by_curr_pic_flag || reader.read_bit();
            use_delta_flags.push(use_delta_flag);
        }

        // ITU-T H.265 (07/2024), 7.4.8: the derivation of DeltaPocS0 and DeltaPocS1 for a predicted set.
        let append_if_room = |deltas: &mut Vec<i32>, delta: i32| {
            if deltas.len() >= MAXIMUM_DECODED_PICTURE_BUFFER_SIZE as usize {
                return false;
            }
            deltas.push(delta);
            true
        };
        let negative = &mut result.negative_picture_order_count_deltas;
        for j in (0..reference_positive_count).rev() {
            let delta = reference.positive_picture_order_count_deltas[j].wrapping_add(delta_rps);
            if delta < 0
                && use_delta_flags[reference_negative_count.wrapping_add(j)]
                && !append_if_room(negative, delta)
            {
                return None;
            }
        }
        if delta_rps < 0 && use_delta_flags[reference_delta_count] && !append_if_room(negative, delta_rps) {
            return None;
        }
        for (j, reference_delta) in reference.negative_picture_order_count_deltas.iter().enumerate() {
            let delta = reference_delta.wrapping_add(delta_rps);
            if delta < 0 && use_delta_flags[j] && !append_if_room(negative, delta) {
                return None;
            }
        }

        let positive = &mut result.positive_picture_order_count_deltas;
        for j in (0..reference_negative_count).rev() {
            let delta = reference.negative_picture_order_count_deltas[j].wrapping_add(delta_rps);
            if delta > 0 && use_delta_flags[j] && !append_if_room(positive, delta) {
                return None;
            }
        }
        if delta_rps > 0 && use_delta_flags[reference_delta_count] && !append_if_room(positive, delta_rps) {
            return None;
        }
        for j in 0..reference_positive_count {
            let delta = reference.positive_picture_order_count_deltas[j].wrapping_add(delta_rps);
            if delta > 0
                && use_delta_flags[reference_negative_count.wrapping_add(j)]
                && !append_if_room(positive, delta)
            {
                return None;
            }
        }
        return Some(result);
    }

    let num_negative_pics = reader.read_unsigned_exp_golomb();
    let num_positive_pics = reader.read_unsigned_exp_golomb();
    if reader.has_overrun()
        || num_negative_pics > MAXIMUM_DECODED_PICTURE_BUFFER_SIZE
        || num_positive_pics > MAXIMUM_DECODED_PICTURE_BUFFER_SIZE.wrapping_sub(num_negative_pics)
    {
        return None;
    }
    // ITU-T H.265 (07/2024), 7.4.8: the derivation of DeltaPocS0 and DeltaPocS1 for an explicit set.
    let mut picture_order_count: i32 = 0;
    for _index in 0..num_negative_pics {
        let delta_poc_s0_minus1 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1); // used_by_curr_pic_s0_flag
        if reader.has_overrun() || delta_poc_s0_minus1 > 0x7FFF {
            return None;
        }
        picture_order_count = picture_order_count.wrapping_sub(delta_poc_s0_minus1.wrapping_add(1) as i32);
        result.negative_picture_order_count_deltas.push(picture_order_count);
    }
    picture_order_count = 0;
    for _index in 0..num_positive_pics {
        let delta_poc_s1_minus1 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1); // used_by_curr_pic_s1_flag
        if reader.has_overrun() || delta_poc_s1_minus1 > 0x7FFF {
            return None;
        }
        picture_order_count = picture_order_count.wrapping_add(delta_poc_s1_minus1.wrapping_add(1) as i32);
        result.positive_picture_order_count_deltas.push(picture_order_count);
    }
    Some(result)
}

// ITU-T H.265 (07/2024), 7.3.2.2.1: seq_parameter_set_rbsp(), from log2_min_luma_coding_block_size_minus3 through the
// colour description in vui_parameters(). Returns the colour description, if the sequence parameter set states one.
fn parse_sequence_parameter_set_colour_description(
    reader: &mut RBSPBitReader<'_>,
    log2_max_pic_order_cnt_lsb_minus4: u32,
) -> Option<CodingIndependentCodePoints> {
    reader.read_unsigned_exp_golomb(); // log2_min_luma_coding_block_size_minus3
    reader.read_unsigned_exp_golomb(); // log2_diff_max_min_luma_coding_block_size
    reader.read_unsigned_exp_golomb(); // log2_min_luma_transform_block_size_minus2
    reader.read_unsigned_exp_golomb(); // log2_diff_max_min_luma_transform_block_size
    reader.read_unsigned_exp_golomb(); // max_transform_hierarchy_depth_inter
    reader.read_unsigned_exp_golomb(); // max_transform_hierarchy_depth_intra
    let scaling_list_enabled_flag = reader.read_bit();
    if scaling_list_enabled_flag {
        let sps_scaling_list_data_present_flag = reader.read_bit();
        if sps_scaling_list_data_present_flag {
            skip_scaling_list_data(reader);
        }
    }
    reader.skip_bits(1); // amp_enabled_flag
    reader.skip_bits(1); // sample_adaptive_offset_enabled_flag
    let pcm_enabled_flag = reader.read_bit();
    if pcm_enabled_flag {
        reader.skip_bits(4); // pcm_sample_bit_depth_luma_minus1
        reader.skip_bits(4); // pcm_sample_bit_depth_chroma_minus1
        reader.read_unsigned_exp_golomb(); // log2_min_pcm_luma_coding_block_size_minus3
        reader.read_unsigned_exp_golomb(); // log2_diff_max_min_pcm_luma_coding_block_size
        reader.skip_bits(1); // pcm_loop_filter_disabled_flag
    }

    let num_short_term_ref_pic_sets = reader.read_unsigned_exp_golomb();
    if reader.has_overrun() || num_short_term_ref_pic_sets > MAXIMUM_SHORT_TERM_REFERENCE_PICTURE_SET_COUNT {
        return None;
    }
    let mut short_term_reference_picture_sets: Vec<ShortTermReferencePictureSet> = Vec::new();
    for _index in 0..num_short_term_ref_pic_sets {
        let set = parse_short_term_reference_picture_set(reader, &short_term_reference_picture_sets)?;
        short_term_reference_picture_sets.push(set);
    }

    let long_term_ref_pics_present_flag = reader.read_bit();
    if long_term_ref_pics_present_flag {
        let num_long_term_ref_pics_sps = reader.read_unsigned_exp_golomb();
        // ITU-T H.265 (07/2024), 7.4.3.2.1: num_long_term_ref_pics_sps is in 0 to 32.
        if reader.has_overrun() || num_long_term_ref_pics_sps > 32 {
            return None;
        }
        for _index in 0..num_long_term_ref_pics_sps {
            reader.skip_bits(log2_max_pic_order_cnt_lsb_minus4.wrapping_add(4) as usize); // lt_ref_pic_poc_lsb_sps
            reader.skip_bits(1); // used_by_curr_pic_lt_sps_flag
        }
    }
    reader.skip_bits(1); // sps_temporal_mvp_enabled_flag
    reader.skip_bits(1); // strong_intra_smoothing_enabled_flag
    let vui_parameters_present_flag = reader.read_bit();
    if !vui_parameters_present_flag {
        return None;
    }

    // ITU-T H.265 (07/2024), E.2.1: vui_parameters(), through matrix_coeffs.
    const EXTENDED_SAMPLE_ASPECT_RATIO: u8 = 255;
    let aspect_ratio_info_present_flag = reader.read_bit();
    if aspect_ratio_info_present_flag && reader.read_bits::<u8>(8) == EXTENDED_SAMPLE_ASPECT_RATIO {
        reader.skip_bits(16); // sar_width
        reader.skip_bits(16); // sar_height
    }
    let overscan_info_present_flag = reader.read_bit();
    if overscan_info_present_flag {
        reader.skip_bits(1); // overscan_appropriate_flag
    }
    let video_signal_type_present_flag = reader.read_bit();
    if !video_signal_type_present_flag {
        return None;
    }
    reader.skip_bits(3); // video_format
    let mut cicp = CodingIndependentCodePoints::default();
    cicp.set_video_full_range_flag(if reader.read_bit() {
        VideoFullRangeFlag::Full
    } else {
        VideoFullRangeFlag::Studio
    });
    let colour_description_present_flag = reader.read_bit();
    if colour_description_present_flag {
        cicp.set_color_primaries(color_primaries_from_code_point(reader.read_bits::<u8>(8).into()));
        cicp.set_transfer_characteristics(transfer_characteristics_from_code_point(
            reader.read_bits::<u8>(8).into(),
        ));
        cicp.set_matrix_coefficients(matrix_coefficients_from_code_point(reader.read_bits::<u8>(8).into()));
    }
    if reader.has_overrun() {
        return None;
    }
    Some(cicp)
}

// Parse the fields needed for parameter-set tracking and output reordering from a complete NAL unit,
// including its header. These do not validate the remaining syntax of the parameter set.
// ITU-T H.265 (07/2024), 7.3.2.2.1: seq_parameter_set_rbsp(), through the colour description in vui_parameters().
pub fn parse_sequence_parameter_set(nal_unit: &[u8]) -> Option<SequenceParameterSet> {
    let header = parse_nal_unit_header(nal_unit)?;
    if header.nal_unit_type != SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE {
        return None;
    }

    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let sps_video_parameter_set_id = reader.read_bits::<u8>(4);
    let sps_max_sub_layers_minus1 = reader.read_bits::<u8>(3);
    let sps_temporal_id_nesting_flag = reader.read_bit();
    // ITU-T H.265 (07/2024), 7.4.3.2.1: sps_max_sub_layers_minus1 is in the range 0 to 6.
    if reader.has_overrun() || sps_max_sub_layers_minus1 > 6 {
        return None;
    }

    let parameters = read_general_profile_tier_level(&mut reader);
    skip_sub_layer_profile_tier_levels(&mut reader, sps_max_sub_layers_minus1);

    let sps_seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    let chroma_format_idc = reader.read_unsigned_exp_golomb();
    let mut separate_colour_plane_flag = false;
    if chroma_format_idc == 3 {
        separate_colour_plane_flag = reader.read_bit();
    }
    let pic_width_in_luma_samples = reader.read_unsigned_exp_golomb();
    let pic_height_in_luma_samples = reader.read_unsigned_exp_golomb();
    let mut conf_win_left_offset: u64 = 0;
    let mut conf_win_right_offset: u64 = 0;
    let mut conf_win_top_offset: u64 = 0;
    let mut conf_win_bottom_offset: u64 = 0;
    let conformance_window_flag = reader.read_bit();
    if conformance_window_flag {
        conf_win_left_offset = u64::from(reader.read_unsigned_exp_golomb());
        conf_win_right_offset = u64::from(reader.read_unsigned_exp_golomb());
        conf_win_top_offset = u64::from(reader.read_unsigned_exp_golomb());
        conf_win_bottom_offset = u64::from(reader.read_unsigned_exp_golomb());
    }
    // ITU-T H.265 (07/2024), 7.4.3.2.1: the conformance window is offset in units of SubWidthC and SubHeightC, which
    // Table 6-1 gives as 2 horizontally for 4:2:0 and 4:2:2, 2 vertically for 4:2:0, and 1 otherwise.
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
    let crop_width: u64 = sub_width_c.wrapping_mul(conf_win_left_offset.wrapping_add(conf_win_right_offset));
    let crop_height: u64 = sub_height_c.wrapping_mul(conf_win_top_offset.wrapping_add(conf_win_bottom_offset));
    // NB: The size is left unknown, rather than the parameter set rejected, when the window is out of range.
    let window_is_in_range =
        crop_width < u64::from(pic_width_in_luma_samples) && crop_height < u64::from(pic_height_in_luma_samples);
    let bit_depth_luma_minus8 = reader.read_unsigned_exp_golomb();
    let bit_depth_chroma_minus8 = reader.read_unsigned_exp_golomb();
    let log2_max_pic_order_cnt_lsb_minus4 = reader.read_unsigned_exp_golomb();

    // ITU-T H.265 (07/2024), 7.4.3.2.1: the counts absent below the highest sub-layer are inferred from it, so the
    // last one coded is the one that bounds the whole stream.
    let sub_layer_ordering_info_is_present = reader.read_bit();
    let mut sps_max_num_reorder_pics: u32 = 0;
    let first_index = if sub_layer_ordering_info_is_present {
        0
    } else {
        sps_max_sub_layers_minus1
    };
    for _index in first_index..=sps_max_sub_layers_minus1 {
        reader.read_unsigned_exp_golomb(); // sps_max_dec_pic_buffering_minus1
        sps_max_num_reorder_pics = reader.read_unsigned_exp_golomb();
        reader.read_unsigned_exp_golomb(); // sps_max_latency_increase_plus1
    }

    // ITU-T H.265 (07/2024), 7.4.3.2.1: sps_seq_parameter_set_id is in 0 to 15, chroma_format_idc in 0 to 3,
    // bit_depth_luma_minus8 and bit_depth_chroma_minus8 in 0 to 8, and log2_max_pic_order_cnt_lsb_minus4 in 0 to 12.
    if reader.has_overrun()
        || sps_seq_parameter_set_id > 15
        || chroma_format_idc > 3
        || bit_depth_luma_minus8 > 8
        || bit_depth_chroma_minus8 > 8
        || log2_max_pic_order_cnt_lsb_minus4 > 12
    {
        return None;
    }

    // The fields up to here are all a decoder needs to be configured, so a colour description that cannot be read is
    // left unspecified rather than failing the whole set.
    let cicp = parse_sequence_parameter_set_colour_description(&mut reader, log2_max_pic_order_cnt_lsb_minus4)
        .unwrap_or_default();

    Some(SequenceParameterSet {
        parameters,
        sps_seq_parameter_set_id: sps_seq_parameter_set_id as u8,
        sps_video_parameter_set_id,
        sps_max_sub_layers_minus1,
        sps_temporal_id_nesting_flag,
        sps_max_num_reorder_pics: sps_max_num_reorder_pics.min(u32::from(MAXIMUM_REORDER_FRAME_COUNT)) as u8,
        chroma_format_idc: chroma_format_idc as u8,
        bit_depth_luma: bit_depth_luma_minus8.wrapping_add(8) as u8,
        bit_depth_chroma: bit_depth_chroma_minus8.wrapping_add(8) as u8,
        pic_width_in_luma_samples,
        pic_height_in_luma_samples,
        width: if window_is_in_range {
            u64::from(pic_width_in_luma_samples).wrapping_sub(crop_width) as u32
        } else {
            0
        },
        height: if window_is_in_range {
            u64::from(pic_height_in_luma_samples).wrapping_sub(crop_height) as u32
        } else {
            0
        },
        cicp,
    })
}

// The PPS that a base layer coded slice segment refers to, from its slice segment header.
// ITU-T H.265 (07/2024), 7.3.6.1: slice_segment_header(), through slice_pic_parameter_set_id.
pub fn picture_parameter_set_id_of_slice(nal_unit: &[u8]) -> Option<u8> {
    let header = parse_nal_unit_header(nal_unit)?;
    if header.nuh_layer_id != 0 || !is_coded_slice(&header) {
        return None;
    }
    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    reader.skip_bits(1); // first_slice_segment_in_pic_flag
    if is_random_access_point(&header) {
        reader.skip_bits(1); // no_output_of_prior_pics_flag
    }
    let slice_pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.265 (07/2024), 7.4.7.1: slice_pic_parameter_set_id is in the range 0 to 63.
    if reader.has_overrun() || slice_pic_parameter_set_id > 63 {
        return None;
    }
    Some(slice_pic_parameter_set_id as u8)
}

// ITU-T H.265 (07/2024), 7.3.2.3.1: pic_parameter_set_rbsp(), whose two IDs open the payload.
pub fn parse_picture_parameter_set(nal_unit: &[u8]) -> Option<PictureParameterSet> {
    let header = parse_nal_unit_header(nal_unit)?;
    if header.nal_unit_type != PICTURE_PARAMETER_SET_NAL_UNIT_TYPE {
        return None;
    }

    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    let pps_pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    let pps_seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.265 (07/2024), 7.4.3.3.1: pps_pic_parameter_set_id is in 0 to 63, pps_seq_parameter_set_id in 0 to 15.
    if reader.has_overrun() || pps_pic_parameter_set_id > 63 || pps_seq_parameter_set_id > 15 {
        return None;
    }

    Some(PictureParameterSet {
        pps_pic_parameter_set_id: pps_pic_parameter_set_id as u8,
        pps_seq_parameter_set_id: pps_seq_parameter_set_id as u8,
    })
}

// ITU-T H.265 (07/2024), F.7.3.2.2.1: a sequence parameter set of a layer above the base layer may leave its format to
// the video parameter set, and then its ID follows sps_ext_or_max_sub_layers_minus1 of 7.
fn multi_layer_extension_sequence_parameter_set_id(nal_unit: &[u8]) -> Option<u8> {
    let multi_layer_extension_marker: u8 = 7;
    let maximum_sequence_parameter_set_id: u32 = 15;

    let mut reader = RBSPBitReader::new(&nal_unit[NAL_UNIT_HEADER_SIZE..]);
    reader.skip_bits(4); // sps_video_parameter_set_id
    if reader.read_bits::<u8>(3) != multi_layer_extension_marker {
        return None;
    }
    let id = reader.read_unsigned_exp_golomb();
    if reader.has_overrun() || id > maximum_sequence_parameter_set_id {
        return None;
    }
    Some(id as u8)
}

fn copy_bytes(bytes: &[u8]) -> ErrorOr<Vec<u8>> {
    let mut copy = Vec::new();
    if copy.try_reserve_exact(bytes.len()).is_err() {
        return Err(Error::from_errno(libc::ENOMEM));
    }
    copy.extend_from_slice(bytes);
    Ok(copy)
}

// ITU-T H.265 (07/2024), 7.4.2.4.1: Replace only the matching ID; retain other definitions.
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
            video_indices: [None; 16],
            sequence_indices: [None; 16],
            picture_indices: [None; 64],
            video: Vec::new(),
            sequence: Vec::new(),
            picture: Vec::new(),
            enhancement_layer: Vec::new(),
        }
    }

    // Views and pointers must be reacquired after updates, which can grow the backing vectors.
    pub fn video_parameter_sets(&self) -> &[StoredVPS] {
        &self.video
    }

    pub fn sequence_parameter_sets(&self) -> &[StoredSPS] {
        &self.sequence
    }

    pub fn picture_parameter_sets(&self) -> &[StoredPPS] {
        &self.picture
    }

    // Not included in sequence_parameter_sets() or picture_parameter_sets().
    pub fn enhancement_layer_sets(&self) -> &[StoredEnhancementLayerSet] {
        &self.enhancement_layer
    }

    pub fn video_parameter_set(&self, id: u8) -> Option<&StoredVPS> {
        let index = (*self.video_indices.get(usize::from(id))?)?;
        Some(&self.video[usize::from(index)])
    }

    pub fn sequence_parameter_set(&self, id: u8) -> Option<&StoredSPS> {
        let index = (*self.sequence_indices.get(usize::from(id))?)?;
        Some(&self.sequence[usize::from(index)])
    }

    pub fn picture_parameter_set(&self, id: u8) -> Option<&StoredPPS> {
        let index = (*self.picture_indices.get(usize::from(id))?)?;
        Some(&self.picture[usize::from(index)])
    }

    // Returns true for each set that defines something the store did not already hold. A repeated definition
    // or another NAL type returns false. A failed update preserves the existing definition.
    pub fn apply_nal_unit(&mut self, nal_unit: &[u8]) -> ErrorOr<bool> {
        let Some(header) = parse_nal_unit_header(nal_unit) else {
            return Err(Error::from_string_literal("Invalid H.265 NAL unit header"));
        };
        if header.nuh_layer_id != 0 {
            let mut id: Option<u8> = None;
            if header.nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE {
                id = multi_layer_extension_sequence_parameter_set_id(nal_unit);
                if let Some(parameters) = parse_sequence_parameter_set(nal_unit)
                    && id.is_none()
                {
                    id = Some(parameters.sps_seq_parameter_set_id);
                }
            } else if header.nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE
                && let Some(parameters) = parse_picture_parameter_set(nal_unit)
            {
                id = Some(parameters.pps_pic_parameter_set_id);
            }
            let Some(id) = id else {
                return Ok(false);
            };

            for set in &mut self.enhancement_layer {
                if set.nal_unit_type != header.nal_unit_type || set.nuh_layer_id != header.nuh_layer_id || set.id != id
                {
                    continue;
                }
                if set.nal_unit == nal_unit {
                    return Ok(false);
                }
                set.nal_unit = copy_bytes(nal_unit)?;
                return Ok(true);
            }
            let bytes = copy_bytes(nal_unit)?;
            if self.enhancement_layer.try_reserve(1).is_err() {
                return Err(Error::from_errno(libc::ENOMEM));
            }
            self.enhancement_layer.push(StoredEnhancementLayerSet {
                nal_unit_type: header.nal_unit_type,
                nuh_layer_id: header.nuh_layer_id,
                id,
                nal_unit: bytes,
            });
            return Ok(true);
        }

        match header.nal_unit_type {
            VIDEO_PARAMETER_SET_NAL_UNIT_TYPE => {
                let Some(parameters) = parse_video_parameter_set(nal_unit) else {
                    return Err(Error::from_string_literal("Invalid H.265 video parameter set"));
                };
                store(
                    &mut self.video,
                    &mut self.video_indices,
                    parameters.vps_video_parameter_set_id,
                    &parameters,
                    nal_unit,
                )
            }
            SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE => {
                let Some(parameters) = parse_sequence_parameter_set(nal_unit) else {
                    return Err(Error::from_string_literal("Invalid H.265 sequence parameter set"));
                };
                store(
                    &mut self.sequence,
                    &mut self.sequence_indices,
                    parameters.sps_seq_parameter_set_id,
                    &parameters,
                    nal_unit,
                )
            }
            PICTURE_PARAMETER_SET_NAL_UNIT_TYPE => {
                let Some(parameters) = parse_picture_parameter_set(nal_unit) else {
                    return Err(Error::from_string_literal("Invalid H.265 picture parameter set"));
                };
                store(
                    &mut self.picture,
                    &mut self.picture_indices,
                    parameters.pps_pic_parameter_set_id,
                    &parameters,
                    nal_unit,
                )
            }
            _ => Ok(false),
        }
    }
}

// ISO/IEC 14496-15: HEVCDecoderConfigurationRecord, whose parameter sets are grouped into per-type arrays rather
// than the two counted runs an avcC carries.
pub fn parse_parameter_sets_from_configuration_record(record: &[u8]) -> Option<ParameterSets<'_>> {
    // configurationVersion through numOfArrays.
    const FIXED_HEADER_SIZE: usize = 23;
    const ARRAY_HEADER_SIZE: usize = 3;
    const LENGTH_SIZE_OFFSET: usize = 21;
    const ARRAY_COUNT_OFFSET: usize = 22;

    if record.len() < FIXED_HEADER_SIZE {
        return None;
    }
    if record[0] > 1 {
        // configurationVersion
        return None;
    }

    let mut parameter_sets = ParameterSets {
        nal_unit_length_size: (record[LENGTH_SIZE_OFFSET] & 0x03).wrapping_add(1),
        ..Default::default()
    };
    // ISO/IEC 14496-15 does not define a three-byte length prefix.
    if parameter_sets.nal_unit_length_size == 3 {
        return None;
    }

    let array_count = record[ARRAY_COUNT_OFFSET];
    let mut remaining_data = &record[FIXED_HEADER_SIZE..];

    for _array_index in 0..array_count {
        if remaining_data.len() < ARRAY_HEADER_SIZE {
            return Some(parameter_sets);
        }
        // The array states a NAL unit type of its own, but each unit's header is what the sets are keyed by.
        let nal_unit_count = (u16::from(remaining_data[1]) << 8) | u16::from(remaining_data[2]);
        remaining_data = &remaining_data[ARRAY_HEADER_SIZE..];

        let mut iterator = NALUnitIterator::new(remaining_data, CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE);
        for _index in 0..nal_unit_count {
            let Some(nal_unit) = iterator.next() else {
                return Some(parameter_sets);
            };

            let Some(header) = parse_nal_unit_header(nal_unit) else {
                continue;
            };
            if header.nal_unit_type == PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE {
                parameter_sets.supplemental_enhancement_information.push(nal_unit);
                continue;
            }
            if header.nuh_layer_id != 0 {
                if header.nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE
                    || header.nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE
                {
                    parameter_sets.enhancement_layer.push(nal_unit);
                }
                continue;
            }
            match header.nal_unit_type {
                VIDEO_PARAMETER_SET_NAL_UNIT_TYPE => parameter_sets.video.push(nal_unit),
                SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE => parameter_sets.sequence.push(nal_unit),
                PICTURE_PARAMETER_SET_NAL_UNIT_TYPE => parameter_sets.picture.push(nal_unit),
                _ => {}
            }
        }
        remaining_data = iterator.remaining_data();
    }

    Some(parameter_sets)
}

// A configuration record holding the stored parameter sets, for frames whose NAL units each follow a four-byte
// length. There is none until the store holds a PPS along with the SPS and VPS it refers to.
// ISO/IEC 14496-15, 8.3.3.1.2: HEVCDecoderConfigurationRecord.
pub fn configuration_record_from_parameter_sets(store: &ParameterSetStore) -> Option<Box<[u8]>> {
    // Each array counts its parameter sets in 16 bits, and gives each a 16-bit length.
    let fits = |nal_unit: &Vec<u8>| nal_unit.len() <= usize::from(u16::MAX);

    // A parameter set is only of use alongside the sets it refers to.
    let mut sequence_parameter_sets: Vec<&StoredSPS> = Vec::new();
    for set in store.sequence_parameter_sets() {
        let video_parameter_set = store.video_parameter_set(set.parameters.sps_video_parameter_set_id);
        if fits(&set.nal_unit)
            && video_parameter_set.is_some_and(|video_parameter_set| fits(&video_parameter_set.nal_unit))
        {
            sequence_parameter_sets.push(set);
        }
    }
    let mut video_parameter_sets: Vec<&StoredVPS> = Vec::new();
    for set in store.video_parameter_sets() {
        let is_referenced = sequence_parameter_sets.iter().any(|sequence_parameter_set| {
            sequence_parameter_set.parameters.sps_video_parameter_set_id == set.parameters.vps_video_parameter_set_id
        });
        if is_referenced {
            video_parameter_sets.push(set);
        }
    }
    let mut picture_parameter_sets: Vec<&StoredPPS> = Vec::new();
    for set in store.picture_parameter_sets() {
        let is_referenced = sequence_parameter_sets.iter().any(|sequence_parameter_set| {
            sequence_parameter_set.parameters.sps_seq_parameter_set_id == set.parameters.pps_seq_parameter_set_id
        });
        if fits(&set.nal_unit) && is_referenced {
            picture_parameter_sets.push(set);
        }
    }
    if picture_parameter_sets.is_empty() {
        return None;
    }
    video_parameter_sets.sort_by_key(|set| set.parameters.vps_video_parameter_set_id);
    sequence_parameter_sets.sort_by_key(|set| set.parameters.sps_seq_parameter_set_id);
    picture_parameter_sets.sort_by_key(|set| set.parameters.pps_pic_parameter_set_id);

    // The record takes its format from the first SPS. Its general_profile_tier_level() is the 12 bytes after the
    // first byte of the SPS.
    let first = sequence_parameter_sets[0];
    if first.parameters.bit_depth_luma > 15 || first.parameters.bit_depth_chroma > 15 {
        return None;
    }
    const PROFILE_TIER_LEVEL_SIZE: usize = 12;
    let mut profile_tier_level = [0u8; PROFILE_TIER_LEVEL_SIZE];
    let mut reader = RBSPBitReader::new(&first.nal_unit[NAL_UNIT_HEADER_SIZE..]);
    reader.skip_bits(8);
    for byte in &mut profile_tier_level {
        *byte = reader.read_bits::<u8>(8);
    }
    if reader.has_overrun() {
        return None;
    }

    let mut record: Vec<u8> = Vec::new();
    record.push(1); // configurationVersion
    record.extend_from_slice(&profile_tier_level);
    record.push(0xf0); // reserved, min_spatial_segmentation_idc
    record.push(0x00);
    record.push(0xfc); // reserved, parallelismType
    record.push(0xfc | first.parameters.chroma_format_idc); // reserved, chromaFormat
    record.push(0xf8 | first.parameters.bit_depth_luma.wrapping_sub(8)); // reserved, bitDepthLumaMinus8
    record.push(0xf8 | first.parameters.bit_depth_chroma.wrapping_sub(8)); // reserved, bitDepthChromaMinus8
    record.push(0x00); // avgFrameRate
    record.push(0x00);
    // constantFrameRate, numTemporalLayers, temporalIdNested, and a lengthSizeMinusOne of 3.
    record.push(
        (first.parameters.sps_max_sub_layers_minus1.wrapping_add(1) << 3)
            | (if first.parameters.sps_temporal_id_nesting_flag {
                0x04
            } else {
                0
            })
            | 3,
    );
    record.push(3); // numOfArrays
    fn append_array<Parameters>(record: &mut Vec<u8>, nal_unit_type: u8, sets: &[&StoredParameterSet<Parameters>]) {
        // array_completeness is 0, as the frames may carry parameter sets of their own.
        record.push(nal_unit_type);
        record.extend_from_slice(&(sets.len() as u16).to_be_bytes());
        for set in sets {
            record.extend_from_slice(&(set.nal_unit.len() as u16).to_be_bytes());
            record.extend_from_slice(&set.nal_unit);
        }
    }
    append_array(&mut record, VIDEO_PARAMETER_SET_NAL_UNIT_TYPE, &video_parameter_sets);
    append_array(
        &mut record,
        SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE,
        &sequence_parameter_sets,
    );
    append_array(
        &mut record,
        PICTURE_PARAMETER_SET_NAL_UNIT_TYPE,
        &picture_parameter_sets,
    );
    Some(record.into_boxed_slice())
}

// general_profile_idc 1, Main.
#[rustfmt::skip]
const MAIN_CONFIGURATION_RECORD: [u8; 111] = [
    0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xf8,
    0xf8, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x18, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60,
    0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00,
    0x01, 0x00, 0x2b, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x03, 0x00, 0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xcb, 0x96, 0x56, 0x54, 0xa4, 0xc2, 0xf0, 0x16, 0x80,
    0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0,
    0x73, 0xc1, 0x89,
];

// general_profile_idc 2, Main 10.
#[rustfmt::skip]
const MAIN_10_CONFIGURATION_RECORD: [u8; 113] = [
    0x01, 0x02, 0x20, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x18, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x02, 0x20,
    0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00,
    0x01, 0x00, 0x2d, 0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x03, 0x00, 0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xca, 0xd9, 0x65, 0x65, 0x4a, 0x4c, 0x2f, 0x01, 0x68,
    0x08, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x40, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44,
    0x01, 0xc0, 0x73, 0xc1, 0x89,
];

// general_profile_idc 4, Main 12.
#[rustfmt::skip]
const MAIN_12_CONFIGURATION_RECORD: [u8; 110] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x99, 0x88, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x99, 0x88, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2b, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x99, 0x88, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xca, 0x52, 0x96, 0x56, 0x54, 0xa4, 0xc2, 0xf0, 0x16, 0x80, 0x80,
    0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0, 0x73,
    0xc1, 0x89,
];

// general_profile_idc 4, Main 4:2:2 10.
#[rustfmt::skip]
const MAIN_4_2_2_10_CONFIGURATION_RECORD: [u8; 111] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfe, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xb0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xc4, 0xb6, 0x59, 0x59, 0x52, 0x93, 0x0b, 0xc0, 0x5a, 0x02, 0x00,
    0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x32, 0x10, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0,
    0x73, 0xc1, 0x89,
];

// general_profile_idc 4, Main 4:2:2 12.
#[rustfmt::skip]
const MAIN_4_2_2_12_CONFIGURATION_RECORD: [u8; 110] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x99, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfe, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x99, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2a, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x99, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xb0, 0x03, 0xc0, 0x80, 0x10, 0xe4, 0x52, 0x96, 0x56, 0x69, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00,
    0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x07, 0x44, 0x01, 0xc1, 0x72, 0xb4,
    0x62, 0x40,
];

// general_profile_idc 4, Main 4:4:4.
#[rustfmt::skip]
const MAIN_4_4_4_CONFIGURATION_RECORD: [u8; 113] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xf8,
    0xf8, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x20, 0xf8, 0x9c, 0xb2, 0xb2, 0xa5, 0x26, 0x17, 0x80, 0xb4, 0x04, 0x00,
    0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x64, 0x20, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc0,
    0x73, 0x18, 0x30, 0x18, 0x90,
];

// general_profile_idc 4, Main 4:4:4 10.
#[rustfmt::skip]
const MAIN_4_4_4_10_CONFIGURATION_RECORD: [u8; 112] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2b, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x1c, 0x9b, 0x2c, 0xac, 0xd2, 0x49, 0x95, 0xe0, 0x2d, 0x01, 0x00, 0x00,
    0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x19, 0x08, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc1, 0x72,
    0x86, 0x0c, 0x46, 0x24,
];

// general_profile_idc 4, Main 4:4:4 12.
#[rustfmt::skip]
const MAIN_4_4_4_12_CONFIGURATION_RECORD: [u8; 113] = [
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x98, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x98, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x98, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x1c, 0x8a, 0x52, 0xca, 0xcd, 0x24, 0x99, 0x5e, 0x02, 0xd0, 0x10, 0x00,
    0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x01, 0x90, 0x80, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc1,
    0x72, 0x86, 0x0c, 0x46, 0x24,
];

// ITU-T H.265 (07/2024), A.3.5: the range extensions profiles state the bit depth and chroma format they are
// limited to through the constraint flags that follow the four source flags.
// ITU-T H.265 (07/2024), 7.3.3: where each flag sits among the 48 constraint indicator bits, which open with the
// four source flags.
const MAX_12BIT_CONSTRAINT_FLAG_INDEX: usize = 4;
const MAX_10BIT_CONSTRAINT_FLAG_INDEX: usize = 5;
const MAX_8BIT_CONSTRAINT_FLAG_INDEX: usize = 6;
const MAX_422CHROMA_CONSTRAINT_FLAG_INDEX: usize = 7;
const MAX_420CHROMA_CONSTRAINT_FLAG_INDEX: usize = 8;
const MAX_MONOCHROME_CONSTRAINT_FLAG_INDEX: usize = 9;

fn constraint_flag(flags: &[u8; 6], index: usize) -> bool {
    (flags[index / 8] & (0x80u8 >> (index % 8))) != 0
}

fn set_constraint_flag(flags: &mut [u8; 6], index: usize) {
    flags[index / 8] |= 0x80u8 >> (index % 8);
}

fn range_extensions_profile(constraint_indicator_flags: &[u8; 6]) -> Option<Profile> {
    let limited_to_12_bit = constraint_flag(constraint_indicator_flags, MAX_12BIT_CONSTRAINT_FLAG_INDEX);
    let limited_to_10_bit = constraint_flag(constraint_indicator_flags, MAX_10BIT_CONSTRAINT_FLAG_INDEX);
    let limited_to_8_bit = constraint_flag(constraint_indicator_flags, MAX_8BIT_CONSTRAINT_FLAG_INDEX);
    let limited_to_4_2_2 = constraint_flag(constraint_indicator_flags, MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
    let limited_to_4_2_0 = constraint_flag(constraint_indicator_flags, MAX_420CHROMA_CONSTRAINT_FLAG_INDEX);
    let limited_to_monochrome = constraint_flag(constraint_indicator_flags, MAX_MONOCHROME_CONSTRAINT_FLAG_INDEX);

    if !limited_to_12_bit {
        return None;
    }
    let mut maximum_bit_depth: u8 = 12;
    if limited_to_8_bit {
        maximum_bit_depth = 8;
    } else if limited_to_10_bit {
        maximum_bit_depth = 10;
    }

    // A profile allowing more than a stream states still covers it, so the intra and still picture profiles resolve
    // to the profile whose bit depth and chroma format they constrain.
    if limited_to_4_2_0 {
        if maximum_bit_depth <= 8 {
            return Some(Profile::Main);
        }
        if maximum_bit_depth <= 10 {
            return Some(Profile::Main10);
        }
        return Some(Profile::Main12);
    }
    if limited_to_4_2_2 {
        if maximum_bit_depth <= 10 {
            return Some(Profile::Main422_10);
        }
        return Some(Profile::Main422_12);
    }
    if limited_to_monochrome {
        return None;
    }
    if maximum_bit_depth <= 8 {
        return Some(Profile::Main444);
    }
    if maximum_bit_depth <= 10 {
        return Some(Profile::Main444_10);
    }
    Some(Profile::Main444_12)
}

impl Parameters {
    // The most constrained profile the stream states conformance to, which is the one a decoder need only
    // support to decode it. Empty for profiles no record was captured for.
    pub fn profile(&self) -> Option<Profile> {
        // ITU-T H.265 (07/2024), A.3: profile_idc identifies a profile only within its own profile space.
        if self.profile_space != 0 {
            return None;
        }

        // ITU-T H.265 (07/2024), A.3.2: general_profile_compatibility_flag[j] equal to 1 specifies that the stream
        // conforms to the profile that general_profile_idc equal to j indicates, whatever profile it names. These two
        // are the most constrained profiles a record was captured for, so a claim to either settles the answer.
        const MAIN_COMPATIBILITY_FLAG: u32 = 1u32 << 1;
        const MAIN_10_COMPATIBILITY_FLAG: u32 = 1u32 << 2;
        // ITU-T H.265 (07/2024), A.3.2: Main decoders also decode streams that conform to the Main Still Picture
        // profile.
        const MAIN_STILL_PICTURE_COMPATIBILITY_FLAG: u32 = 1u32 << 3;
        if (self.profile_compatibility_flags & (MAIN_COMPATIBILITY_FLAG | MAIN_STILL_PICTURE_COMPATIBILITY_FLAG)) != 0 {
            return Some(Profile::Main);
        }
        if (self.profile_compatibility_flags & MAIN_10_COMPATIBILITY_FLAG) != 0 {
            return Some(Profile::Main10);
        }

        match self.profile_idc {
            1 | 3 => Some(Profile::Main),
            2 => Some(Profile::Main10),
            4 => range_extensions_profile(&self.constraint_indicator_flags),
            _ => None,
        }
    }
}

// A configuration record standing in for streams carrying this profile, so that a platform decoder can be asked
// what it supports before any stream has arrived. Empty for profiles that no record was captured for. The
// constraint flags are needed because the range extensions profiles all share one profile_idc.
pub fn representative_configuration_record_for_profile(profile: Profile) -> &'static [u8] {
    match profile {
        Profile::Main => &MAIN_CONFIGURATION_RECORD,
        Profile::Main10 => &MAIN_10_CONFIGURATION_RECORD,
        Profile::Main12 => &MAIN_12_CONFIGURATION_RECORD,
        Profile::Main422_10 => &MAIN_4_2_2_10_CONFIGURATION_RECORD,
        Profile::Main422_12 => &MAIN_4_2_2_12_CONFIGURATION_RECORD,
        Profile::Main444 => &MAIN_4_4_4_CONFIGURATION_RECORD,
        Profile::Main444_10 => &MAIN_4_4_4_10_CONFIGURATION_RECORD,
        Profile::Main444_12 => &MAIN_4_4_4_12_CONFIGURATION_RECORD,
    }
}

// Parameters that resolve to this profile and nothing more, for keying answers that depend only on it.
pub fn canonical_parameters_for_profile(profile: Profile) -> Parameters {
    let mut parameters = Parameters::default();
    // ITU-T H.265 (07/2024), 7.4.4: "When general_profile_space is equal to 0,
    // general_profile_compatibility_flag[ general_profile_idc ] shall be equal to 1."
    match profile {
        Profile::Main => {
            parameters.profile_idc = 1;
            parameters.profile_compatibility_flags = 1u32 << 1;
            return parameters;
        }
        Profile::Main10 => {
            parameters.profile_idc = 2;
            parameters.profile_compatibility_flags = 1u32 << 2;
            return parameters;
        }
        _ => {}
    }

    // Only the flags the profile is read back from are set, so that the result resolves to it and states nothing
    // about the source or bit rate constraints a real stream would carry.
    let set_flag = |parameters: &mut Parameters, index: usize| {
        set_constraint_flag(&mut parameters.constraint_indicator_flags, index);
    };
    parameters.profile_idc = 4;
    parameters.profile_compatibility_flags = 1u32 << 4;
    set_flag(&mut parameters, MAX_12BIT_CONSTRAINT_FLAG_INDEX);
    match profile {
        Profile::Main12 => {
            set_flag(&mut parameters, MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
            set_flag(&mut parameters, MAX_420CHROMA_CONSTRAINT_FLAG_INDEX);
            parameters
        }
        Profile::Main422_10 => {
            set_flag(&mut parameters, MAX_10BIT_CONSTRAINT_FLAG_INDEX);
            set_flag(&mut parameters, MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
            parameters
        }
        Profile::Main422_12 => {
            set_flag(&mut parameters, MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
            parameters
        }
        Profile::Main444 => {
            set_flag(&mut parameters, MAX_10BIT_CONSTRAINT_FLAG_INDEX);
            set_flag(&mut parameters, MAX_8BIT_CONSTRAINT_FLAG_INDEX);
            parameters
        }
        Profile::Main444_10 => {
            set_flag(&mut parameters, MAX_10BIT_CONSTRAINT_FLAG_INDEX);
            parameters
        }
        Profile::Main444_12 => parameters,
        _ => unreachable!(),
    }
}

#[cfg(test)]
pub(crate) mod tests;

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;
use crate::codecs::codec_string::{consume_one_digit_decimal, consume_two_digit_decimal, next_is, next_is_any_of};
use crate::codecs::dolby_vision::dolby_vision_maximum_scene_luminance_of_t35;
use crate::codecs::hdr10_plus::hdr10_plus_maximum_scene_luminance;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
    color_primaries_from_code_point, matrix_coefficients_from_code_point, transfer_characteristics_from_code_point,
};
use crate::color::color_metadata::{
    Chromaticity, ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume,
};
use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use ak::GenericLexer;
use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum Tier {
    Main,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OptionalFields {
    pub monochrome: bool,
    // The chroma subsampling defaults to 110, which is 4:2:0. Note that Subsampling's own default is 4:4:4.
    pub subsampling: Subsampling,
    pub chroma_sample_position: u8,
    pub cicp: CodingIndependentCodePoints,
}

impl Default for OptionalFields {
    fn default() -> Self {
        Self {
            monochrome: false,
            subsampling: Subsampling::yuv420(),
            chroma_sample_position: 0,
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::BT709,
                TransferCharacteristics::BT709,
                MatrixCoefficients::BT709,
                VideoFullRangeFlag::Studio,
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Parameters {
    pub profile: u8,
    pub level: u8,
    pub tier: Tier,
    pub bit_depth: u8,
    pub optional_fields: OptionalFields,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            profile: 0,
            level: 0,
            tier: Tier::Main,
            bit_depth: 0,
            optional_fields: OptionalFields::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SequenceHeader {
    pub parameters: Parameters,
    pub max_frame_size: IntSize,
}

fn next_is_part_of_codec_parameters(lexer: &GenericLexer<'_, u8>) -> bool {
    next_is(lexer, |character| character == b'.')
        || next_is(lexer, |character| character.is_ascii_digit())
        || next_is_any_of(lexer, b"avMH")
}

fn profile_and_color_config_is_valid(profile: u8, bit_depth: u8, subsampling: Subsampling) -> bool {
    match profile {
        0 => [8, 10].contains(&bit_depth) && subsampling == Subsampling::yuv420(),
        1 => [8, 10].contains(&bit_depth) && subsampling == Subsampling::yuv444(),
        2 => {
            if bit_depth == 12 {
                return [Subsampling::yuv420(), Subsampling::yuv422(), Subsampling::yuv444()].contains(&subsampling);
            }
            [8, 10].contains(&bit_depth) && subsampling == Subsampling::yuv422()
        }
        _ => false,
    }
}

pub fn parameters_are_valid(parameters: &Parameters) -> bool {
    if parameters.level > 23 && parameters.level != 31 {
        return false;
    }
    if parameters.tier == Tier::High && parameters.level < 8 {
        return false;
    }

    let optional_fields = &parameters.optional_fields;
    if !profile_and_color_config_is_valid(parameters.profile, parameters.bit_depth, optional_fields.subsampling) {
        return false;
    }

    let is_420 = optional_fields.subsampling == Subsampling::yuv420();
    if optional_fields.chroma_sample_position != 0 && !is_420 {
        return false;
    }

    if optional_fields.monochrome {
        if parameters.profile == 1 {
            return false;
        }
        if !is_420 {
            return false;
        }
        if optional_fields.chroma_sample_position != 0 {
            return false;
        }
    }

    if optional_fields.cicp.matrix_coefficients() == MatrixCoefficients::Identity {
        if optional_fields.subsampling != Subsampling::yuv444() {
            return false;
        }
        if optional_fields.cicp.video_full_range_flag() != VideoFullRangeFlag::Full {
            return false;
        }
    }

    true
}

// https://aomediacodec.github.io/av1-isobmff/#codecsparam
pub fn parse_codec_parameters(lexer: &mut GenericLexer<'_, u8>) -> Option<Parameters> {
    if !lexer.consume_specific(b'.') {
        return None;
    }
    let profile = consume_one_digit_decimal(lexer);
    if !lexer.consume_specific(b'.') {
        return None;
    }
    let level = consume_two_digit_decimal(lexer);
    let (Some(profile), Some(level)) = (profile, level) else {
        return None;
    };
    if lexer.is_eof() {
        return None;
    }

    let tier = if lexer.consume_specific(b'M') {
        Tier::Main
    } else if lexer.consume_specific(b'H') {
        Tier::High
    } else {
        return None;
    };

    if !lexer.consume_specific(b'.') {
        return None;
    }
    let bit_depth = consume_two_digit_decimal(lexer)?;

    let mut optional_fields = OptionalFields::default();
    if next_is_part_of_codec_parameters(lexer) {
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let monochrome = consume_one_digit_decimal(lexer)?;
        if monochrome > 1 {
            return None;
        }

        if !lexer.consume_specific(b'.') {
            return None;
        }
        let chroma_subsampling_x = consume_one_digit_decimal(lexer);
        let chroma_subsampling_y = consume_one_digit_decimal(lexer);
        let chroma_sample_position = consume_one_digit_decimal(lexer);
        let (Some(chroma_subsampling_x), Some(chroma_subsampling_y), Some(chroma_sample_position)) =
            (chroma_subsampling_x, chroma_subsampling_y, chroma_sample_position)
        else {
            return None;
        };
        if chroma_subsampling_x > 1 || chroma_subsampling_y > 1 {
            return None;
        }
        if chroma_sample_position > 2 {
            return None;
        }

        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_color_primaries = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_transfer_characteristics = consume_two_digit_decimal(lexer);
        if !lexer.consume_specific(b'.') {
            return None;
        }
        let parsed_matrix_coefficients = consume_two_digit_decimal(lexer);
        let (Some(parsed_color_primaries), Some(parsed_transfer_characteristics), Some(parsed_matrix_coefficients)) = (
            parsed_color_primaries,
            parsed_transfer_characteristics,
            parsed_matrix_coefficients,
        ) else {
            return None;
        };

        if !lexer.consume_specific(b'.') {
            return None;
        }
        let video_full_range = consume_one_digit_decimal(lexer)?;
        if video_full_range > 1 {
            return None;
        }

        if next_is_part_of_codec_parameters(lexer) {
            return None;
        }

        let parsed_cicp = CodingIndependentCodePoints::new(
            color_primaries_from_code_point(parsed_color_primaries.into()),
            transfer_characteristics_from_code_point(parsed_transfer_characteristics.into()),
            matrix_coefficients_from_code_point(parsed_matrix_coefficients.into()),
            if video_full_range == 1 {
                VideoFullRangeFlag::Full
            } else {
                VideoFullRangeFlag::Studio
            },
        );
        if !parsed_cicp.is_valid_or_unspecified() {
            return None;
        }

        optional_fields.monochrome = monochrome == 1;
        optional_fields.subsampling = Subsampling::new(chroma_subsampling_x == 1, chroma_subsampling_y == 1);
        optional_fields.chroma_sample_position = chroma_sample_position;
        optional_fields.cicp = parsed_cicp;
    }

    let parameters = Parameters {
        profile,
        level,
        tier,
        bit_depth,
        optional_fields,
    };
    if !parameters_are_valid(&parameters) {
        return None;
    }
    Some(parameters)
}

const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_METADATA: u8 = 5;
const METADATA_TYPE_HDR_CLL: u64 = 1;
const METADATA_TYPE_HDR_MDCV: u64 = 2;
const METADATA_TYPE_ITUT_T35: u64 = 4;
const SELECT_SCREEN_CONTENT_TOOLS: u8 = 2;

fn bit_depth_from_configuration_record(profile: u8, high_bitdepth: bool, twelve_bit: bool) -> u8 {
    if profile == 2 && high_bitdepth {
        return if twelve_bit { 12 } else { 10 };
    }
    if high_bitdepth { 10 } else { 8 }
}

// https://aomediacodec.github.io/av1-spec/#sequence-header-obu-syntax
fn parse_sequence_header_obu(obu: &[u8]) -> Option<SequenceHeader> {
    let mut reader = BitReader::new(obu);
    let mut sequence_header = SequenceHeader::default();
    let parameters = &mut sequence_header.parameters;

    parameters.profile = reader.read_bits::<u8>(3);
    reader.skip_bits(1); // still_picture
    let reduced_still_picture_header = reader.read_bit();

    if reduced_still_picture_header {
        parameters.level = reader.read_bits::<u8>(5);
    } else {
        let mut decoder_model_info_present = false;
        let mut buffer_delay_length: u8 = 0;
        let timing_info_present_flag = reader.read_bit();
        if timing_info_present_flag {
            reader.skip_bits(32); // num_units_in_display_tick
            reader.skip_bits(32); // time_scale
            let equal_picture_interval = reader.read_bit();
            if equal_picture_interval {
                reader.read_exp_golomb(); // num_ticks_per_picture_minus_1
            }

            decoder_model_info_present = reader.read_bit();
            if decoder_model_info_present {
                buffer_delay_length = reader.read_bits::<u8>(5).wrapping_add(1);
                reader.skip_bits(32); // num_units_in_decoding_tick
                reader.skip_bits(5); // buffer_removal_time_length_minus_1
                reader.skip_bits(5); // frame_presentation_time_length_minus_1
            }
        }

        let initial_display_delay_present = reader.read_bit();
        let operating_point_count = i32::from(reader.read_bits::<u8>(5)).wrapping_add(1);
        for index in 0..operating_point_count {
            reader.skip_bits(12); // operating_point_idc
            let level = reader.read_bits::<u8>(5);
            let mut tier = Tier::Main;
            if level > 7 && reader.read_bit() {
                // seq_tier
                tier = Tier::High;
            }

            if index == 0 {
                parameters.level = level;
                parameters.tier = tier;
            }

            if decoder_model_info_present && reader.read_bit() {
                // decoder_model_present_for_this_op
                reader.skip_bits(usize::from(buffer_delay_length)); // decoder_buffer_delay
                reader.skip_bits(usize::from(buffer_delay_length)); // encoder_buffer_delay
                reader.skip_bits(1); // low_delay_mode_flag
            }
            if initial_display_delay_present && reader.read_bit() {
                // initial_display_delay_present_for_this_op
                reader.skip_bits(4); // initial_display_delay_minus_1
            }

            if reader.has_overrun() {
                return None;
            }
        }
    }

    let frame_width_bits = i32::from(reader.read_bits::<u8>(4)).wrapping_add(1);
    let frame_height_bits = i32::from(reader.read_bits::<u8>(4)).wrapping_add(1);
    let max_frame_width = reader.read_bits::<u32>(frame_width_bits as usize).wrapping_add(1);
    let max_frame_height = reader.read_bits::<u32>(frame_height_bits as usize).wrapping_add(1);
    sequence_header.max_frame_size = IntSize::new(max_frame_width as i32, max_frame_height as i32);
    let parameters = &mut sequence_header.parameters;
    let optional_fields = &mut parameters.optional_fields;

    if !reduced_still_picture_header && reader.read_bit() {
        // frame_id_numbers_present_flag
        reader.skip_bits(4 + 3); // delta_frame_id_length_minus_2, additional_frame_id_length_minus_1
    }

    reader.skip_bits(3); // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter

    if !reduced_still_picture_header {
        reader.skip_bits(4); // enable_interintra_compound through enable_dual_filter
        let enable_order_hint = reader.read_bit();
        if enable_order_hint {
            reader.skip_bits(2); // enable_jnt_comp, enable_ref_frame_mvs
        }

        let mut force_screen_content_tools: u8 = SELECT_SCREEN_CONTENT_TOOLS;
        let seq_choose_screen_content_tools = reader.read_bit();
        if !seq_choose_screen_content_tools {
            force_screen_content_tools = reader.read_bits::<u8>(1);
        }
        if force_screen_content_tools > 0 && !reader.read_bit() {
            // seq_choose_integer_mv
            reader.skip_bits(1); // seq_force_integer_mv
        }

        if enable_order_hint {
            reader.skip_bits(3); // order_hint_bits_minus_1
        }
    }

    reader.skip_bits(3); // enable_superres, enable_cdef, enable_restoration

    // https://aomediacodec.github.io/av1-spec/#color-config-syntax
    let high_bitdepth = reader.read_bit();
    let mut twelve_bit = false;
    if parameters.profile == 2 && high_bitdepth {
        twelve_bit = reader.read_bit();
    }
    parameters.bit_depth = bit_depth_from_configuration_record(parameters.profile, high_bitdepth, twelve_bit);

    if parameters.profile != 1 {
        optional_fields.monochrome = reader.read_bit();
    }

    let mut color_primaries = ColorPrimaries::Unspecified;
    let mut transfer_characteristics = TransferCharacteristics::Unspecified;
    let mut matrix_coefficients = MatrixCoefficients::Unspecified;
    let color_description_present_flag = reader.read_bit();
    if color_description_present_flag {
        color_primaries = color_primaries_from_code_point(reader.read_bits::<u8>(8).into());
        transfer_characteristics = transfer_characteristics_from_code_point(reader.read_bits::<u8>(8).into());
        matrix_coefficients = matrix_coefficients_from_code_point(reader.read_bits::<u8>(8).into());
    }

    let is_srgb = color_primaries == ColorPrimaries::BT709
        && transfer_characteristics == TransferCharacteristics::SRGB
        && matrix_coefficients == MatrixCoefficients::Identity;

    let mut video_full_range_flag = VideoFullRangeFlag::Full;
    if !is_srgb || optional_fields.monochrome {
        video_full_range_flag = if reader.read_bit() {
            VideoFullRangeFlag::Full
        } else {
            VideoFullRangeFlag::Studio
        };
    }
    optional_fields.cicp = CodingIndependentCodePoints::new(
        color_primaries,
        transfer_characteristics,
        matrix_coefficients,
        video_full_range_flag,
    );

    // Only 4:2:0 at twelve bits states its subsampling; every other combination is implied by the profile.
    optional_fields.subsampling = Subsampling::yuv420();
    if !optional_fields.monochrome {
        if is_srgb || parameters.profile == 1 {
            optional_fields.subsampling = Subsampling::new(false, false);
        } else if parameters.profile == 2 && parameters.bit_depth == 12 {
            let subsampling_x = reader.read_bit();
            let subsampling_y = subsampling_x && reader.read_bit();
            optional_fields.subsampling = Subsampling::new(subsampling_x, subsampling_y);
        } else if parameters.profile == 2 {
            optional_fields.subsampling = Subsampling::new(true, false);
        }

        if optional_fields.subsampling.x() && optional_fields.subsampling.y() {
            optional_fields.chroma_sample_position = reader.read_bits::<u8>(2);
        }
    }

    if reader.has_overrun() {
        return None;
    }
    if !parameters_are_valid(&sequence_header.parameters) {
        return None;
    }
    Some(sequence_header)
}

#[allow(clippy::upper_case_acronyms)]
struct OBU<'a> {
    obu_type: u8,
    payload: &'a [u8],
}

// https://aomediacodec.github.io/av1-spec/#obu-syntax
// Walks a series of OBUs, stopping at the first malformed one.
struct OBUIterator<'a> {
    remaining_data: &'a [u8],
    has_error: bool,
}

impl<'a> OBUIterator<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            remaining_data: data,
            has_error: false,
        }
    }

    fn fail(&mut self) -> Option<OBU<'a>> {
        self.has_error = true;
        None
    }
}

impl<'a> Iterator for OBUIterator<'a> {
    type Item = OBU<'a>;

    fn next(&mut self) -> Option<OBU<'a>> {
        if self.has_error || self.remaining_data.is_empty() {
            return None;
        }

        let mut reader = BitReader::new(self.remaining_data);
        let obu_forbidden_bit = reader.read_bit();
        if obu_forbidden_bit {
            return self.fail();
        }
        let obu_type = reader.read_bits::<u8>(4);
        let has_extension = reader.read_bit();
        let has_size_field = reader.read_bit();
        reader.skip_bits(1); // obu_reserved_1bit
        if has_extension {
            reader.skip_bits(8); // temporal_id, spatial_id and reserved bits
        }

        let payload_size = if has_size_field { reader.read_leb128() } else { 0 };
        if reader.has_overrun() {
            return self.fail();
        }

        let header_size = reader.bit_position() / 8;
        let mut payload = &self.remaining_data[header_size..];
        if has_size_field {
            if payload_size > payload.len() as u64 {
                return self.fail();
            }
            payload = &payload[..payload_size as usize];
        }

        self.remaining_data = &self.remaining_data[header_size.wrapping_add(payload.len())..];
        Some(OBU { obu_type, payload })
    }
}

// Reads the sequence header out of a series of OBUs, whether they are a coded frame or a configuration record's
// own OBUs. Only the coded frames that begin a coded video sequence carry one.
pub fn parse_sequence_header(obus: &[u8]) -> Option<SequenceHeader> {
    for obu in OBUIterator::new(obus) {
        if obu.obu_type == OBU_SEQUENCE_HEADER {
            return parse_sequence_header_obu(obu.payload);
        }
    }
    None
}

// https://aomediacodec.github.io/av1-spec/#metadata-obu-syntax
// https://aomediacodec.github.io/av1-spec/#trailing-bits-syntax
// The metadata read here ends on a byte boundary, so its trailing one bit starts a byte of its own.
fn without_byte_aligned_trailing_bits(payload: &[u8]) -> Option<&[u8]> {
    let trailing_one_bit_byte: u8 = 0x80;
    let mut size = payload.len();
    while size > 0 {
        if payload[size.wrapping_sub(1)] == 0 {
            size = size.wrapping_sub(1);
            continue;
        }
        if payload[size.wrapping_sub(1)] != trailing_one_bit_byte {
            return None;
        }
        return Some(&payload[..size.wrapping_sub(1)]);
    }
    None
}

fn read_high_dynamic_range_metadata_obu(obu: &[u8], metadata: &mut ColorMetadata) {
    let Some(payload) = without_byte_aligned_trailing_bits(obu) else {
        return;
    };
    let mut reader = BitReader::new(payload);
    let metadata_type = reader.read_leb128();
    if metadata_type == METADATA_TYPE_HDR_CLL {
        let information = ContentLightLevelInformation {
            maximum_content_light_level: reader.read_bits::<u16>(16),
            maximum_frame_average_light_level: reader.read_bits::<u16>(16),
        };
        if !reader.has_overrun() {
            metadata.content_light_level_information = Some(information);
        }
    } else if metadata_type == METADATA_TYPE_HDR_MDCV {
        // The chromaticities are 0.16 fixed point, and the maximum and minimum luminances are 24.8 and 18.14.
        let chromaticity_units_per_unit: f32 = 65_536.0;
        let maximum_luminance_units_per_candela_per_square_metre: f32 = 256.0;
        let minimum_luminance_units_per_candela_per_square_metre: f32 = 16_384.0;
        let read_chromaticity = |reader: &mut BitReader<'_>| Chromaticity {
            x: f32::from(reader.read_bits::<u16>(16)) / chromaticity_units_per_unit,
            y: f32::from(reader.read_bits::<u16>(16)) / chromaticity_units_per_unit,
        };
        let volume = MasteringDisplayColorVolume {
            red: read_chromaticity(&mut reader),
            green: read_chromaticity(&mut reader),
            blue: read_chromaticity(&mut reader),
            white_point: read_chromaticity(&mut reader),
            maximum_luminance: reader.read_bits::<u32>(32) as f32
                / maximum_luminance_units_per_candela_per_square_metre,
            minimum_luminance: reader.read_bits::<u32>(32) as f32
                / minimum_luminance_units_per_candela_per_square_metre,
        };
        if !reader.has_overrun() {
            metadata.mastering_display_color_volume = Some(volume);
        }
    } else if metadata_type == METADATA_TYPE_ITUT_T35 && !reader.has_overrun() {
        let t35_message = &payload[reader.bit_position() / 8..];
        let mut luminance = hdr10_plus_maximum_scene_luminance(t35_message);
        if luminance.is_none() {
            luminance = dolby_vision_maximum_scene_luminance_of_t35(t35_message);
        }
        if luminance.is_some() {
            metadata.maximum_scene_luminance = luminance;
        }
    }
}

// The HDR metadata of the metadata OBUs in a series of OBUs. Fields that no OBU carries are left empty.
pub fn high_dynamic_range_metadata_of_obus(obus: &[u8]) -> ColorMetadata {
    let mut metadata = ColorMetadata::default();
    for obu in OBUIterator::new(obus) {
        if obu.obu_type == OBU_METADATA {
            read_high_dynamic_range_metadata_obu(obu.payload, &mut metadata);
        }
    }
    metadata
}

// A configuration record without the configuration OBUs, which are optional in it.
pub fn configuration_record(parameters: &Parameters) -> [u8; 4] {
    let optional_fields = &parameters.optional_fields;
    let tier: u8 = if parameters.tier == Tier::High { 1 } else { 0 };
    let high_bitdepth: u8 = if parameters.bit_depth > 8 { 1 } else { 0 };
    let twelve_bit: u8 = if parameters.bit_depth == 12 { 1 } else { 0 };
    [
        0x81, // marker and version
        (parameters.profile << 5) | parameters.level,
        (tier << 7)
            | (high_bitdepth << 6)
            | (twelve_bit << 5)
            | (u8::from(optional_fields.monochrome) << 4)
            | (u8::from(optional_fields.subsampling.x()) << 3)
            | (u8::from(optional_fields.subsampling.y()) << 2)
            | optional_fields.chroma_sample_position,
        0, // initial_presentation_delay
    ]
}

// https://aomediacodec.github.io/av1-isobmff/#av1codecconfigurationbox-syntax
pub fn parse_configuration_record(record: &[u8]) -> Option<Parameters> {
    let mut reader = BitReader::new(record);
    let marker = reader.read_bit();
    if !marker {
        return None;
    }
    if reader.read_bits::<u8>(7) != 1 {
        // version
        return None;
    }

    let mut parameters = Parameters {
        profile: reader.read_bits::<u8>(3),
        ..Default::default()
    };
    parameters.level = reader.read_bits::<u8>(5);
    parameters.tier = if reader.read_bit() { Tier::High } else { Tier::Main };
    let high_bitdepth = reader.read_bit();
    let twelve_bit = reader.read_bit();

    let optional_fields = &mut parameters.optional_fields;
    optional_fields.monochrome = reader.read_bit();
    let chroma_subsampling_x = reader.read_bit();
    let chroma_subsampling_y = reader.read_bit();
    optional_fields.subsampling = Subsampling::new(chroma_subsampling_x, chroma_subsampling_y);
    optional_fields.chroma_sample_position = reader.read_bits::<u8>(2);
    reader.skip_bits(3); // Reserved
    reader.skip_bits(5); // initial_presentation_delay_present and the delay or reserved bits
    if reader.has_overrun() {
        return None;
    }

    parameters.bit_depth = bit_depth_from_configuration_record(parameters.profile, high_bitdepth, twelve_bit);

    // The colour description is the only part of the sequence header that the record does not already carry.
    parameters.optional_fields.cicp = CodingIndependentCodePoints::default();
    if let Some(sequence_header) = parse_sequence_header(&record[reader.bit_position() / 8..]) {
        parameters.optional_fields.cicp = sequence_header.parameters.optional_fields.cicp;
    }

    if !parameters_are_valid(&parameters) {
        return None;
    }
    Some(parameters)
}

#[cfg(test)]
mod tests;

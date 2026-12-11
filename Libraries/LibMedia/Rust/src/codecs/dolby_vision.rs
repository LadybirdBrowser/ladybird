/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codecs::bit_reader::BitReader;

// Dolby does not publish the RPU syntax, so this follows FFmpeg's parser in libavcodec/dovi_rpudec.c. Only the fields
// that precede the level 1 metadata are read, and everything else is skipped.

const RPU_PREFIX: u8 = 0x19;
const RPU_TYPE_WITH_DISPLAY_MANAGEMENT: u8 = 2;
const RPU_FORMAT_PROFILE_MASK: u16 = 0x700;
const FIXED_POINT_COEFFICIENTS: u8 = 0;
const FLOATING_POINT_COEFFICIENTS: u8 = 1;
const MINIMUM_FIXED_POINT_FRACTION_BITS: u64 = 13;
const MAXIMUM_FIXED_POINT_FRACTION_BITS: u64 = 32;
const MAXIMUM_BIT_DEPTH_MINUS_8: u64 = 8;
const MAXIMUM_PIVOT_COUNT_MINUS_2: u64 = 7;
const POLYNOMIAL_MAPPING: u64 = 0;
const MULTIVARIATE_MULTIPLE_REGRESSION_MAPPING: u64 = 1;
const MAXIMUM_POLYNOMIAL_ORDER_MINUS_1: u64 = 1;
const MAXIMUM_MULTIVARIATE_MULTIPLE_REGRESSION_ORDER_MINUS_1: u8 = 2;
const MULTIVARIATE_MULTIPLE_REGRESSION_COEFFICIENTS_PER_ORDER: usize = 7;
const LINEAR_DEAD_ZONE_QUANTIZATION: u8 = 0;

// The colour transform of the display management metadata: the YCbCr to RGB matrix and offsets, the RGB to LMS matrix,
// the signal's transfer, bit depth, colour space, chroma format and range, and the source display's luminance range
// and diagonal.
const DISPLAY_MANAGEMENT_COLOR_TRANSFORM_BIT_COUNT: usize =
    9 * 16 + 3 * 32 + 9 * 16 + 3 * 16 + 32 + 5 + 2 + 2 + 2 + 12 + 12 + 10;
const LEVEL_1_EXTENSION_BLOCK: u8 = 1;
const PERCEPTUAL_QUANTIZER_CODE_BIT_COUNT: usize = 12;

fn luminance_of_perceptual_quantizer_code(code: u16) -> f32 {
    // SMPTE ST 2084's EOTF.
    let m1: f64 = 2610.0 / 16384.0;
    let m2: f64 = 2523.0 / 4096.0 * 128.0;
    let c1: f64 = 3424.0 / 4096.0;
    let c2: f64 = 2413.0 / 4096.0 * 32.0;
    let c3: f64 = 2392.0 / 4096.0 * 32.0;
    let peak_luminance: f64 = 10000.0;
    let signal = f64::from(code) / f64::from((1u32 << PERCEPTUAL_QUANTIZER_CODE_BIT_COUNT) - 1);
    let signal_power = ak::math::pow(signal, 1.0 / m2);
    let linear = ak::math::pow((signal_power - c1).max(0.0) / (c2 - c3 * signal_power), 1.0 / m1);
    (linear * peak_luminance) as f32
}

// The brightest light in the scene in cd/m², from the level 1 metadata of a Dolby Vision RPU. The RPU is unescaped and
// begins with its 0x19 prefix, which is how an H.265 NAL unit of type 62 carries it after its header. Empty for an RPU
// that carries no display management metadata.
pub fn dolby_vision_maximum_scene_luminance(rpu: &[u8]) -> Option<f32> {
    if rpu.is_empty() || rpu[0] != RPU_PREFIX {
        return None;
    }

    let mut reader = BitReader::new(&rpu[1..]);
    if reader.read_bits::<u8>(6) != RPU_TYPE_WITH_DISPLAY_MANAGEMENT {
        return None;
    }
    let rpu_format = reader.read_bits::<u16>(11);
    reader.skip_bits(4 + 4); // vdr_rpu_profile, vdr_rpu_level

    if !reader.read_bit() {
        // vdr_seq_info_present_flag
        return None;
    }
    reader.skip_bits(1); // chroma_resampling_explicit_filter_flag
    let coefficient_data_type = reader.read_bits::<u8>(2);
    let mut coefficient_fraction_bit_count: u64 = 0;
    if coefficient_data_type == FIXED_POINT_COEFFICIENTS {
        coefficient_fraction_bit_count = reader.read_exp_golomb();
        if !(MINIMUM_FIXED_POINT_FRACTION_BITS..=MAXIMUM_FIXED_POINT_FRACTION_BITS)
            .contains(&coefficient_fraction_bit_count)
        {
            return None;
        }
    } else if coefficient_data_type != FLOATING_POINT_COEFFICIENTS {
        return None;
    }
    reader.skip_bits(2 + 1); // vdr_rpu_normalized_idc, bl_video_full_range_flag

    if (rpu_format & RPU_FORMAT_PROFILE_MASK) != 0 {
        return None;
    }
    let base_layer_bit_depth_minus_8 = reader.read_exp_golomb();
    // The upper bits of the enhancement layer's bit depth hold the ext_mapping_idc.
    let enhancement_layer_bit_depth_minus_8 = reader.read_exp_golomb() & 0xFF;
    reader.read_exp_golomb(); // vdr_bit_depth_minus8
    if base_layer_bit_depth_minus_8 > MAXIMUM_BIT_DEPTH_MINUS_8
        || enhancement_layer_bit_depth_minus_8 > MAXIMUM_BIT_DEPTH_MINUS_8
    {
        return None;
    }
    let base_layer_bit_depth = base_layer_bit_depth_minus_8.wrapping_add(8);
    let enhancement_layer_bit_depth = enhancement_layer_bit_depth_minus_8.wrapping_add(8);
    reader.skip_bits(1); // spatial_resampling_filter_flag
    let display_management_compression = reader.read_bits::<u8>(3);
    reader.skip_bits(1); // el_spatial_resampling_filter_flag
    let uses_nonlinear_quantization = !reader.read_bit(); // disable_residual_flag

    let display_management_metadata_is_present = reader.read_bit();
    if display_management_compression > 1 {
        return None;
    }

    let skip_coefficient = |reader: &mut BitReader<'_>| {
        if coefficient_data_type == FIXED_POINT_COEFFICIENTS {
            reader.read_exp_golomb();
            reader.skip_bits(coefficient_fraction_bit_count as usize);
        } else {
            reader.skip_bits(32);
        }
    };

    if reader.read_bit() {
        // use_prev_vdr_rpu_flag
        reader.read_exp_golomb(); // prev_vdr_rpu_id
    } else {
        reader.read_exp_golomb(); // vdr_rpu_id
        reader.read_exp_golomb(); // mapping_color_space
        reader.read_exp_golomb(); // mapping_chroma_format_idc

        let mut pivot_counts: [u64; 3] = [0; 3];
        for pivot_count in &mut pivot_counts {
            let pivot_count_minus_2 = reader.read_exp_golomb();
            if pivot_count_minus_2 > MAXIMUM_PIVOT_COUNT_MINUS_2 {
                return None;
            }
            *pivot_count = pivot_count_minus_2.wrapping_add(2);
            reader.skip_bits(pivot_count.wrapping_mul(base_layer_bit_depth) as usize);
        }

        let mut nonlinear_quantization_method: u8 = 0;
        if uses_nonlinear_quantization {
            nonlinear_quantization_method = reader.read_bits::<u8>(3);
            if nonlinear_quantization_method > LINEAR_DEAD_ZONE_QUANTIZATION {
                return None;
            }
            reader.skip_bits(2u64.wrapping_mul(base_layer_bit_depth) as usize); // nlq_pred_pivot_value
        }
        reader.read_exp_golomb(); // num_x_partitions_minus1
        reader.read_exp_golomb(); // num_y_partitions_minus1

        for pivot_count in pivot_counts {
            let mut piece: u64 = 0;
            while piece.wrapping_add(1) < pivot_count {
                let mapping = reader.read_exp_golomb();
                if mapping == POLYNOMIAL_MAPPING {
                    let order_minus_1 = reader.read_exp_golomb();
                    if order_minus_1 > MAXIMUM_POLYNOMIAL_ORDER_MINUS_1 {
                        return None;
                    }
                    if order_minus_1 == 0 && reader.read_bit() {
                        // linear_interp_flag
                        return None;
                    }
                    for _coefficient in 0..order_minus_1.wrapping_add(2) {
                        skip_coefficient(&mut reader);
                    }
                } else if mapping == MULTIVARIATE_MULTIPLE_REGRESSION_MAPPING {
                    let order_minus_1 = reader.read_bits::<u8>(2);
                    if order_minus_1 > MAXIMUM_MULTIVARIATE_MULTIPLE_REGRESSION_ORDER_MINUS_1 {
                        return None;
                    }
                    skip_coefficient(&mut reader); // mmr_constant
                    for _coefficient in 0..usize::from(order_minus_1)
                        .wrapping_add(1)
                        .wrapping_mul(MULTIVARIATE_MULTIPLE_REGRESSION_COEFFICIENTS_PER_ORDER)
                    {
                        skip_coefficient(&mut reader);
                    }
                } else {
                    return None;
                }
                piece = piece.wrapping_add(1);
            }
        }

        if uses_nonlinear_quantization {
            for _component in 0..3 {
                reader.skip_bits(enhancement_layer_bit_depth as usize); // nlq_offset
                skip_coefficient(&mut reader); // vdr_in_max
                if nonlinear_quantization_method == LINEAR_DEAD_ZONE_QUANTIZATION {
                    skip_coefficient(&mut reader); // linear_deadzone_slope
                    skip_coefficient(&mut reader); // linear_deadzone_threshold
                }
            }
        }
    }

    if !display_management_metadata_is_present {
        return None;
    }
    reader.read_exp_golomb(); // affected_dm_metadata_id
    reader.read_exp_golomb(); // current_dm_metadata_id
    reader.read_exp_golomb(); // scene_refresh_flag
    if display_management_compression == 0 {
        reader.skip_bits(DISPLAY_MANAGEMENT_COLOR_TRANSFORM_BIT_COUNT);
    }

    // The level 1 metadata is among the content mapping version 2.9 extension blocks, which come first.
    let block_count = reader.read_exp_golomb();
    reader.align_to_byte();
    let mut block: u64 = 0;
    while block < block_count && !reader.has_overrun() {
        let block_byte_count = reader.read_exp_golomb();
        let level = reader.read_bits::<u8>(8);
        if level == LEVEL_1_EXTENSION_BLOCK {
            // min_pq, max_pq and avg_pq
            if block_byte_count.wrapping_mul(8) < 3u64.wrapping_mul(PERCEPTUAL_QUANTIZER_CODE_BIT_COUNT as u64) {
                return None;
            }
            reader.skip_bits(PERCEPTUAL_QUANTIZER_CODE_BIT_COUNT); // min_pq
            let maximum_code = reader.read_bits::<u16>(PERCEPTUAL_QUANTIZER_CODE_BIT_COUNT);
            if reader.has_overrun() || maximum_code == 0 {
                return None;
            }
            return Some(luminance_of_perceptual_quantizer_code(maximum_code));
        }
        reader.skip_bits(block_byte_count.wrapping_mul(8) as usize);
        block = block.wrapping_add(1);
    }
    None
}

const UNITED_STATES_COUNTRY_CODE: u8 = 0xB5;
const DOLBY_TERMINAL_PROVIDER_CODE: u16 = 0x003B;
const DOLBY_VISION_TERMINAL_PROVIDER_ORIENTED_CODE: u32 = 0x00000800;
// The fields of an EMDF container header are fixed for Dolby Vision, so they read as one 27-bit value.
const EMDF_HEADER: u32 = 0x01BE6841;
const EMDF_HEADER_BIT_COUNT: usize = 27;
const MINIMUM_EMDF_PAYLOAD_SIZE: u32 = 6;
const MAXIMUM_EMDF_PAYLOAD_SIZE: u32 = 512;

// EMDF's variable_bits(): a value that grows by another group of bits for as long as a following bit is set. Two
// groups of 8 bits are enough for any payload size up to the maximum, so a third makes the size invalid.
fn read_emdf_payload_size(reader: &mut BitReader<'_>) -> Option<u32> {
    let group_bit_count: usize = 8;
    let mut value = reader.read_bits::<u32>(group_bit_count);
    if !reader.read_bit() {
        return Some(value);
    }
    value = (value.wrapping_add(1) << group_bit_count) | reader.read_bits::<u32>(group_bit_count);
    if reader.read_bit() {
        return None;
    }
    Some(value)
}

// The same, from an ITU-T T.35 message that begins with its country code, which is how an AV1 metadata OBU carries an
// RPU. Empty for any other message.
pub fn dolby_vision_maximum_scene_luminance_of_t35(t35_message: &[u8]) -> Option<f32> {
    let mut reader = BitReader::new(t35_message);
    if reader.read_bits::<u8>(8) != UNITED_STATES_COUNTRY_CODE {
        return None;
    }
    if reader.read_bits::<u16>(16) != DOLBY_TERMINAL_PROVIDER_CODE {
        return None;
    }
    if reader.read_bits::<u32>(32) != DOLBY_VISION_TERMINAL_PROVIDER_ORIENTED_CODE {
        return None;
    }
    if reader.read_bits::<u32>(EMDF_HEADER_BIT_COUNT) != EMDF_HEADER {
        return None;
    }
    let payload_size = read_emdf_payload_size(&mut reader).unwrap_or(0);
    if reader.has_overrun() || !(MINIMUM_EMDF_PAYLOAD_SIZE..=MAXIMUM_EMDF_PAYLOAD_SIZE).contains(&payload_size) {
        return None;
    }

    // The payload is off byte alignment by a bit, and the RPU in it lacks the prefix an H.265 NAL unit gives it.
    let mut rpu = [0u8; MAXIMUM_EMDF_PAYLOAD_SIZE as usize + 1];
    rpu[0] = RPU_PREFIX;
    for index in 0..payload_size as usize {
        rpu[index.wrapping_add(1)] = reader.read_bits::<u8>(8);
    }
    if reader.has_overrun() {
        return None;
    }
    dolby_vision_maximum_scene_luminance(&rpu[..(payload_size as usize).wrapping_add(1)])
}

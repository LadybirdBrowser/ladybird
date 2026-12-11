/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/GenericShorthands.h>
#include <AK/QuickSort.h>
#include <LibMediaCodecs/BitReader.h>
#include <LibMediaCodecs/Codecs/CodecString.h>
#include <LibMediaCodecs/Codecs/H264.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/RBSPBitReader.h>
#include <LibMediaCodecs/Codecs/SupplementalEnhancementInformation.h>

namespace Media::Codecs {

Optional<H264::Parameters> H264::parse_codec_parameters(GenericLexer& lexer)
{
    if (!lexer.consume_specific('.'))
        return {};

    auto profile_idc = consume_two_digit_hexadecimal(lexer);
    auto constraint_set_flags = consume_two_digit_hexadecimal(lexer);
    auto level_idc = consume_two_digit_hexadecimal(lexer);
    if (!profile_idc.has_value() || !constraint_set_flags.has_value() || !level_idc.has_value() || !lexer.is_eof())
        return {};

    return Parameters {
        *profile_idc,
        *constraint_set_flags,
        *level_idc,
    };
}

Optional<H264::Parameters> H264::parse_configuration_record(ReadonlyBytes record)
{
    static constexpr size_t MINIMUM_RECORD_SIZE = 4;
    if (record.size() < MINIMUM_RECORD_SIZE)
        return {};

    // Version 1 is the only version defined, and is what distinguishes a configuration record from Annex B data.
    if (record[0] != 1)
        return {};

    return Parameters {
        record[1],
        record[2],
        record[3],
    };
}

static constexpr size_t NAL_UNIT_HEADER_SIZE = 1;
static constexpr u8 FORBIDDEN_ZERO_BIT_MASK = 0x80;
static constexpr u8 NAL_UNIT_TYPE_MASK = 0x1F;
static constexpr u8 SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE = 7;
static constexpr u8 PICTURE_PARAMETER_SET_NAL_UNIT_TYPE = 8;
static constexpr u8 SEQUENCE_PARAMETER_SET_EXTENSION_NAL_UNIT_TYPE = 13;
static constexpr u8 SUBSET_SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE = 15;
static constexpr u8 NAL_REF_IDC_MASK = 0x60;
static constexpr u8 NAL_REF_IDC_SHIFT = 5;
static constexpr u8 FIRST_CODED_SLICE_NAL_UNIT_TYPE = 1;
static constexpr u8 LAST_CODED_SLICE_NAL_UNIT_TYPE = 5;
static constexpr u8 INSTANTANEOUS_DECODING_REFRESH_NAL_UNIT_TYPE = 5;
static constexpr u8 SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE = 6;

// The profiles whose sequence parameter sets carry the chroma format and scaling matrix fields.
// ITU-T H.264 (08/2024), 7.3.2.1.1.
static bool profile_has_chroma_format_fields(u8 profile_idc)
{
    return first_is_one_of(profile_idc, 100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135);
}

// ITU-T H.264 (08/2024), 7.3.2.1.1.1: scaling_list().
static void skip_scaling_list(Codecs::RBSPBitReader& reader, size_t entry_count)
{
    i32 last_scale = 8;
    i32 next_scale = 8;
    for (size_t index = 0; index < entry_count; index++) {
        if (next_scale != 0)
            next_scale = (last_scale + reader.read_signed_exp_golomb() + 256) % 256;
        if (next_scale != 0)
            last_scale = next_scale;
    }
}

// ITU-T H.264 (08/2024), E.1.2: hrd_parameters().
static void skip_hrd_parameters(Codecs::RBSPBitReader& reader)
{
    auto coded_picture_buffer_count = reader.read_unsigned_exp_golomb() + 1;
    reader.skip_bits(4); // bit_rate_scale
    reader.skip_bits(4); // cpb_size_scale
    for (u32 index = 0; index < coded_picture_buffer_count; index++) {
        if (reader.has_overrun())
            return;
        reader.read_unsigned_exp_golomb(); // bit_rate_value_minus1
        reader.read_unsigned_exp_golomb(); // cpb_size_value_minus1
        reader.skip_bits(1);               // cbr_flag
    }
    reader.skip_bits(5); // initial_cpb_removal_delay_length_minus1
    reader.skip_bits(5); // cpb_removal_delay_length_minus1
    reader.skip_bits(5); // dpb_output_delay_length_minus1
    reader.skip_bits(5); // time_offset_length
}

static constexpr u8 MAXIMUM_REORDER_FRAME_COUNT = 16;

struct VideoUsabilityInformation {
    CodingIndependentCodePoints cicp;
    Optional<u32> stated_max_reorder_frame_count;
};

// ITU-T H.264 (08/2024), E.1.1: vui_parameters(), through max_num_reorder_frames.
static VideoUsabilityInformation parse_video_usability_information(Codecs::RBSPBitReader& reader)
{
    VideoUsabilityInformation information;

    static constexpr u8 EXTENDED_SAMPLE_ASPECT_RATIO = 255;

    if (reader.read_bit()) { // aspect_ratio_info_present_flag
        auto aspect_ratio_idc = reader.read_bits<u8>(8);
        if (aspect_ratio_idc == EXTENDED_SAMPLE_ASPECT_RATIO) {
            reader.skip_bits(16); // sar_width
            reader.skip_bits(16); // sar_height
        }
    }
    if (reader.read_bit())   // overscan_info_present_flag
        reader.skip_bits(1); // overscan_appropriate_flag
    if (reader.read_bit()) { // video_signal_type_present_flag
        reader.skip_bits(3); // video_format
        auto video_full_range_flag = reader.read_bit();
        information.cicp.set_video_full_range_flag(video_full_range_flag ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio);
        if (reader.read_bit()) { // colour_description_present_flag
            information.cicp.set_color_primaries(color_primaries_from_code_point(reader.read_bits<u8>(8)));
            information.cicp.set_transfer_characteristics(transfer_characteristics_from_code_point(reader.read_bits<u8>(8)));
            information.cicp.set_matrix_coefficients(matrix_coefficients_from_code_point(reader.read_bits<u8>(8)));
        }
    }
    if (reader.read_bit()) {               // chroma_loc_info_present_flag
        reader.read_unsigned_exp_golomb(); // chroma_sample_loc_type_top_field
        reader.read_unsigned_exp_golomb(); // chroma_sample_loc_type_bottom_field
    }
    if (reader.read_bit()) {  // timing_info_present_flag
        reader.skip_bits(32); // num_units_in_tick
        reader.skip_bits(32); // time_scale
        reader.skip_bits(1);  // fixed_frame_rate_flag
    }

    auto has_nal_hrd_parameters = reader.read_bit();
    if (has_nal_hrd_parameters)
        skip_hrd_parameters(reader);
    auto has_vcl_hrd_parameters = reader.read_bit();
    if (has_vcl_hrd_parameters)
        skip_hrd_parameters(reader);
    if (has_nal_hrd_parameters || has_vcl_hrd_parameters)
        reader.skip_bits(1); // low_delay_hrd_flag
    reader.skip_bits(1);     // pic_struct_present_flag

    if (!reader.read_bit()) // bitstream_restriction_flag
        return information;
    reader.skip_bits(1);                                                            // motion_vectors_over_pic_boundaries_flag
    reader.read_unsigned_exp_golomb();                                              // max_bytes_per_pic_denom
    reader.read_unsigned_exp_golomb();                                              // max_bits_per_mb_denom
    reader.read_unsigned_exp_golomb();                                              // log2_max_mv_length_horizontal
    reader.read_unsigned_exp_golomb();                                              // log2_max_mv_length_vertical
    information.stated_max_reorder_frame_count = reader.read_unsigned_exp_golomb(); // max_num_reorder_frames
    return information;
}

static u8 max_reorder_frame_count_for_level(u8 level_idc, u32 macroblocks_per_frame)
{
    auto max_decoded_picture_buffer_macroblocks = [level_idc]() -> Optional<u32> {
        switch (level_idc) {
        case 10:
            return 396;
        case 11:
            return 900;
        case 12:
        case 13:
        case 20:
            return 2376;
        case 21:
            return 4752;
        case 22:
        case 30:
            return 8100;
        case 31:
            return 18000;
        case 32:
            return 20480;
        case 40:
        case 41:
            return 32768;
        case 42:
            return 34816;
        case 50:
            return 110400;
        case 51:
        case 52:
            return 184320;
        case 60:
        case 61:
        case 62:
            return 696320;
        default:
            return {};
        }
    }();

    if (!max_decoded_picture_buffer_macroblocks.has_value() || macroblocks_per_frame == 0)
        return MAXIMUM_REORDER_FRAME_COUNT;
    return static_cast<u8>(min(*max_decoded_picture_buffer_macroblocks / macroblocks_per_frame, static_cast<u32>(MAXIMUM_REORDER_FRAME_COUNT)));
}

// ITU-T H.264 (08/2024), Table 7-1: nal_unit_type 1 through 5 carry coded slices.
bool H264::is_coded_slice(u8 nal_unit_header)
{
    auto nal_unit_type = nal_unit_header & NAL_UNIT_TYPE_MASK;
    return nal_unit_type >= FIRST_CODED_SLICE_NAL_UNIT_TYPE && nal_unit_type <= LAST_CODED_SLICE_NAL_UNIT_TYPE;
}

// ITU-T H.264 (08/2024), 7.4.1: zero marks a coded slice as part of a non-reference picture.
u8 H264::nal_ref_idc(u8 nal_unit_header)
{
    return (nal_unit_header & NAL_REF_IDC_MASK) >> NAL_REF_IDC_SHIFT;
}

// ITU-T H.264 (08/2024), Table 7-1.
ColorMetadata H264::high_dynamic_range_metadata_of_nal_unit(ReadonlyBytes nal_unit)
{
    if (nal_unit.size() <= NAL_UNIT_HEADER_SIZE || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0)
        return {};
    if ((nal_unit[0] & NAL_UNIT_TYPE_MASK) != SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE)
        return {};
    return high_dynamic_range_metadata_of_sei_payload(nal_unit.slice(NAL_UNIT_HEADER_SIZE));
}

bool H264::begins_coded_video_sequence(u8 nal_unit_header)
{
    return (nal_unit_header & NAL_UNIT_TYPE_MASK) == INSTANTANEOUS_DECODING_REFRESH_NAL_UNIT_TYPE;
}

bool H264::is_parameter_set(u8 nal_unit_header)
{
    auto nal_unit_type = nal_unit_header & NAL_UNIT_TYPE_MASK;
    return nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE
        || nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE
        || nal_unit_type == SEQUENCE_PARAMETER_SET_EXTENSION_NAL_UNIT_TYPE
        || nal_unit_type == SUBSET_SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE;
}

// ITU-T H.264 (08/2024), 7.3.2.1.1: seq_parameter_set_data().
Optional<H264::SequenceParameterSet> H264::parse_sequence_parameter_set(ReadonlyBytes nal_unit)
{
    if (nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0)
        return {};
    if ((nal_unit[0] & NAL_UNIT_TYPE_MASK) != SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE)
        return {};
    Codecs::RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    auto profile_idc = reader.read_bits<u8>(8);
    // constraint_set0_flag through constraint_set5_flag, then reserved_zero_2bits, as a configuration record stores them.
    auto constraint_set_flags = reader.read_bits<u8>(8);
    auto constraint_set3_flag = (constraint_set_flags & 0x10) != 0;
    auto level_idc = reader.read_bits<u8>(8);
    auto seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.264 (08/2024), 7.4.2.1.1: seq_parameter_set_id is in the range 0 to 31.
    if (reader.has_overrun() || seq_parameter_set_id > 31)
        return {};

    // ITU-T H.264 (08/2024), 7.4.2.1.1: absent chroma_format_idc is inferred as 1 (4:2:0), and absent bit depths as 8.
    u32 chroma_format_idc = 1;
    bool separate_colour_plane_flag = false;
    u32 bit_depth_luma_minus8 = 0;
    u32 bit_depth_chroma_minus8 = 0;
    if (profile_has_chroma_format_fields(profile_idc)) {
        chroma_format_idc = reader.read_unsigned_exp_golomb();
        if (chroma_format_idc == 3)
            separate_colour_plane_flag = reader.read_bit();
        bit_depth_luma_minus8 = reader.read_unsigned_exp_golomb();
        bit_depth_chroma_minus8 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1);     // qpprime_y_zero_transform_bypass_flag
        if (reader.read_bit()) { // seq_scaling_matrix_present_flag
            auto scaling_list_count = chroma_format_idc != 3 ? 8 : 12;
            for (auto index = 0; index < scaling_list_count; index++) {
                if (reader.read_bit()) // seq_scaling_list_present_flag
                    skip_scaling_list(reader, index < 6 ? 16 : 64);
            }
        }
    }

    reader.read_unsigned_exp_golomb(); // log2_max_frame_num_minus4
    auto picture_order_count_type = reader.read_unsigned_exp_golomb();
    if (picture_order_count_type == 0) {
        reader.read_unsigned_exp_golomb(); // log2_max_pic_order_cnt_lsb_minus4
    } else if (picture_order_count_type == 1) {
        reader.skip_bits(1);             // delta_pic_order_always_zero_flag
        reader.read_signed_exp_golomb(); // offset_for_non_ref_pic
        reader.read_signed_exp_golomb(); // offset_for_top_to_bottom_field
        auto cycle_length = reader.read_unsigned_exp_golomb();
        for (u32 index = 0; index < cycle_length; index++) {
            if (reader.has_overrun())
                return {};
            reader.read_signed_exp_golomb(); // offset_for_ref_frame
        }
    }

    reader.read_unsigned_exp_golomb(); // max_num_ref_frames
    reader.skip_bits(1);               // gaps_in_frame_num_value_allowed_flag
    auto width_in_macroblocks = reader.read_unsigned_exp_golomb() + 1;
    auto height_in_map_units = reader.read_unsigned_exp_golomb() + 1;
    auto is_frame_only = reader.read_bit();
    if (!is_frame_only)
        reader.skip_bits(1); // mb_adaptive_frame_field_flag
    reader.skip_bits(1);     // direct_8x8_inference_flag
    u32 frame_crop_left_offset = 0;
    u32 frame_crop_right_offset = 0;
    u32 frame_crop_top_offset = 0;
    u32 frame_crop_bottom_offset = 0;
    if (reader.read_bit()) { // frame_cropping_flag
        frame_crop_left_offset = reader.read_unsigned_exp_golomb();
        frame_crop_right_offset = reader.read_unsigned_exp_golomb();
        frame_crop_top_offset = reader.read_unsigned_exp_golomb();
        frame_crop_bottom_offset = reader.read_unsigned_exp_golomb();
    }

    VideoUsabilityInformation video_usability_information;
    if (reader.read_bit()) // vui_parameters_present_flag
        video_usability_information = parse_video_usability_information(reader);
    auto stated_count = video_usability_information.stated_max_reorder_frame_count;

    // ITU-T H.264 (08/2024), 7.4.2.1.1: chroma_format_idc is in 0 to 3, and bit_depth_luma_minus8 and
    // bit_depth_chroma_minus8 in 0 to 6.
    if (reader.has_overrun() || chroma_format_idc > 3 || bit_depth_luma_minus8 > 6 || bit_depth_chroma_minus8 > 6)
        return {};

    // ITU-T H.264 (08/2024), 7.4.2.1.1: The frame is PicWidthInMbs * 16 luma samples wide and FrameHeightInMbs * 16
    // high, where FrameHeightInMbs = (2 - frame_mbs_only_flag) * PicHeightInMapUnits, less the cropping rectangle's
    // offsets in units of CropUnitX and CropUnitY. With ChromaArrayType equal to 0, CropUnitX = 1 and
    // CropUnitY = 2 - frame_mbs_only_flag; otherwise, CropUnitX = SubWidthC and
    // CropUnitY = SubHeightC * (2 - frame_mbs_only_flag).
    auto chroma_array_type = separate_colour_plane_flag ? 0 : chroma_format_idc;
    u64 sub_width_c = chroma_array_type == 1 || chroma_array_type == 2 ? 2 : 1;
    u64 sub_height_c = chroma_array_type == 1 ? 2 : 1;
    u64 field_factor = is_frame_only ? 1 : 2;
    u64 crop_unit_x = chroma_array_type == 0 ? 1 : sub_width_c;
    u64 crop_unit_y = (chroma_array_type == 0 ? 1 : sub_height_c) * field_factor;
    u64 uncropped_width = static_cast<u64>(width_in_macroblocks) * 16;
    u64 uncropped_height = static_cast<u64>(height_in_map_units) * field_factor * 16;
    u64 crop_width = crop_unit_x * (static_cast<u64>(frame_crop_left_offset) + frame_crop_right_offset);
    u64 crop_height = crop_unit_y * (static_cast<u64>(frame_crop_top_offset) + frame_crop_bottom_offset);
    // NB: The size is left unknown, rather than the parameter set rejected, when the cropping is out of range.
    auto has_size = crop_width < uncropped_width && crop_height < uncropped_height
        && uncropped_width <= NumericLimits<u32>::max() && uncropped_height <= NumericLimits<u32>::max();
    // ITU-T H.264 (08/2024), E.2.1: Infer absent max_num_reorder_frames as zero for these
    // profiles with constraint_set3_flag set, and as MaxDpbFrames otherwise.
    SequenceParameterSet parameter_set {
        .seq_parameter_set_id = static_cast<u8>(seq_parameter_set_id),
        .max_num_reorder_frames = 0,
        .profile_idc = profile_idc,
        .constraint_set_flags = constraint_set_flags,
        .level_idc = level_idc,
        .chroma_format_idc = static_cast<u8>(chroma_format_idc),
        .bit_depth_luma = static_cast<u8>(bit_depth_luma_minus8 + 8),
        .bit_depth_chroma = static_cast<u8>(bit_depth_chroma_minus8 + 8),
        .cicp = video_usability_information.cicp,
        .width = has_size ? static_cast<u32>(uncropped_width - crop_width) : 0,
        .height = has_size ? static_cast<u32>(uncropped_height - crop_height) : 0,
    };
    if (stated_count.has_value()) {
        parameter_set.max_num_reorder_frames = static_cast<u8>(min(*stated_count, static_cast<u32>(MAXIMUM_REORDER_FRAME_COUNT)));
    } else if (!(constraint_set3_flag && first_is_one_of(profile_idc, 44, 86, 100, 110, 122, 244))) {
        auto height_in_macroblocks = height_in_map_units * (is_frame_only ? 1 : 2);
        parameter_set.max_num_reorder_frames = max_reorder_frame_count_for_level(level_idc, width_in_macroblocks * height_in_macroblocks);
    }
    return parameter_set;
}

// ITU-T H.264 (08/2024), 7.3.2.2: pic_parameter_set_rbsp(), through seq_parameter_set_id.
Optional<H264::PictureParameterSet> H264::parse_picture_parameter_set(ReadonlyBytes nal_unit)
{
    if (nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0)
        return {};
    if ((nal_unit[0] & NAL_UNIT_TYPE_MASK) != PICTURE_PARAMETER_SET_NAL_UNIT_TYPE)
        return {};
    Codecs::RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    auto pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    auto seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.264 (08/2024), 7.4.2.2: pic_parameter_set_id is in 0 to 255, seq_parameter_set_id in 0 to 31.
    if (reader.has_overrun() || pic_parameter_set_id > 255 || seq_parameter_set_id > 31)
        return {};
    return PictureParameterSet {
        .pic_parameter_set_id = static_cast<u8>(pic_parameter_set_id),
        .seq_parameter_set_id = static_cast<u8>(seq_parameter_set_id),
    };
}

// ITU-T H.264 (08/2024), 7.3.3: slice_header(), through pic_parameter_set_id.
Optional<u8> H264::picture_parameter_set_id_of_slice(ReadonlyBytes nal_unit)
{
    if (nal_unit.is_empty() || (nal_unit[0] & FORBIDDEN_ZERO_BIT_MASK) != 0)
        return {};
    // Table 7-1: the slices of a non-IDR and an IDR picture, and partition A of a non-IDR one, carry a slice header.
    auto nal_unit_type = nal_unit[0] & NAL_UNIT_TYPE_MASK;
    if (nal_unit_type != 1 && nal_unit_type != 2 && nal_unit_type != 5)
        return {};
    Codecs::RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    (void)reader.read_unsigned_exp_golomb(); // first_mb_in_slice
    (void)reader.read_unsigned_exp_golomb(); // slice_type
    auto pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    if (reader.has_overrun() || pic_parameter_set_id > 255)
        return {};
    return static_cast<u8>(pic_parameter_set_id);
}

// ISO/IEC 14496-15, 5.3.3.1.2: AVCDecoderConfigurationRecord.
Optional<FixedArray<u8>> H264::configuration_record_from_parameter_sets(ParameterSetStore const& store)
{
    // The record counts 31 SPSs and 255 PPSs at most, and gives each a 16-bit length.
    static constexpr size_t maximum_sequence_parameter_set_count = 31;
    static constexpr size_t maximum_picture_parameter_set_count = 255;
    auto fits = [](ByteBuffer const& nal_unit) { return nal_unit.size() <= NumericLimits<u16>::max(); };

    Vector<ParameterSetStore::StoredSPS const*, 2> sequence_parameter_sets;
    Array<bool, 32> sequence_parameter_set_is_in_record {};
    for (auto const& set : store.sequence_parameter_sets()) {
        if (!fits(set.nal_unit) || sequence_parameter_sets.size() == maximum_sequence_parameter_set_count)
            continue;
        sequence_parameter_sets.append(&set);
        sequence_parameter_set_is_in_record[set.parameters.seq_parameter_set_id] = true;
    }
    // A PPS is only of use alongside the SPS it refers to.
    Vector<ParameterSetStore::StoredPPS const*, 2> picture_parameter_sets;
    for (auto const& set : store.picture_parameter_sets()) {
        auto sequence_id = set.parameters.seq_parameter_set_id;
        if (fits(set.nal_unit) && picture_parameter_sets.size() < maximum_picture_parameter_set_count && sequence_parameter_set_is_in_record[sequence_id])
            picture_parameter_sets.append(&set);
    }
    if (sequence_parameter_sets.is_empty() || picture_parameter_sets.is_empty())
        return {};
    // ISO/IEC 14496-15, 5.3.3.1.2: The parameter sets are in ascending order of their IDs.
    quick_sort(sequence_parameter_sets, [](auto const* a, auto const* b) { return a->parameters.seq_parameter_set_id < b->parameters.seq_parameter_set_id; });
    quick_sort(picture_parameter_sets, [](auto const* a, auto const* b) { return a->parameters.pic_parameter_set_id < b->parameters.pic_parameter_set_id; });

    // An SPS's header byte is followed by profile_idc, the constraint flags and level_idc. The record takes the first
    // SPS's profile, the constraint flags that every SPS sets, and the highest level.
    auto const& first = *sequence_parameter_sets.first();
    auto has_chroma_fields = first_is_one_of(first.parameters.profile_idc, 100, 110, 122, 144);
    u8 constraint_flags = 0xff;
    u8 level = 0;
    for (auto const* set : sequence_parameter_sets) {
        constraint_flags &= set->nal_unit[2];
        level = max(level, set->nal_unit[3]);
    }
    ByteBuffer record;
    record.append(1); // configurationVersion
    record.append(first.nal_unit[1]);
    record.append(constraint_flags);
    record.append(level);
    record.append(0xfc | 3);                              // reserved, lengthSizeMinusOne
    record.append(0xe0 | sequence_parameter_sets.size()); // reserved, numOfSequenceParameterSets
    auto append_parameter_set = [&](ReadonlyBytes nal_unit) {
        BigEndian<u16> size = static_cast<u16>(nal_unit.size());
        record.append(&size, sizeof(size));
        record.append(nal_unit);
    };
    for (auto const* set : sequence_parameter_sets)
        append_parameter_set(set->nal_unit);
    record.append(picture_parameter_sets.size()); // numOfPictureParameterSets
    for (auto const* set : picture_parameter_sets)
        append_parameter_set(set->nal_unit);
    if (has_chroma_fields) {
        record.append(0xfc | first.parameters.chroma_format_idc);
        record.append(0xf8 | (first.parameters.bit_depth_luma - 8));
        record.append(0xf8 | (first.parameters.bit_depth_chroma - 8));
        record.append(0); // numOfSequenceParameterSetExt
    }
    return MUST(FixedArray<u8>::create(record.span()));
}

H264::ParameterSetStore::ParameterSetStore()
{
    m_sequence_indices.fill(ABSENT);
    m_picture_indices.fill(ABSENT);
}

H264::ParameterSetStore::StoredSPS const* H264::ParameterSetStore::sequence_parameter_set(u8 id) const
{
    if (id >= m_sequence_indices.size() || m_sequence_indices[id] == ABSENT)
        return nullptr;
    return &m_sequence[m_sequence_indices[id]];
}

H264::ParameterSetStore::StoredPPS const* H264::ParameterSetStore::picture_parameter_set(u8 id) const
{
    if (m_picture_indices[id] == ABSENT)
        return nullptr;
    return &m_picture[m_picture_indices[id]];
}

ErrorOr<bool> H264::ParameterSetStore::apply_nal_unit(ReadonlyBytes nal_unit)
{
    if (nal_unit.is_empty())
        return Error::from_string_literal("Empty H.264 NAL unit");

    // ITU-T H.264 (08/2024), 7.4.1.2.1: Replace only the matching ID; retain other definitions.
    // Append new IDs without removing or reordering entries, so indices survive vector growth.
    auto store = [](auto& entries, auto& indices, u8 id, auto const& parameters, ReadonlyBytes nal_unit) -> ErrorOr<bool> {
        using Entry = typename RemoveReference<decltype(entries)>::ValueType;

        if (indices[id] != ABSENT) {
            auto& stored_data = entries[indices[id]];
            if (stored_data.nal_unit.bytes() == nal_unit)
                return false;
            auto bytes = TRY(ByteBuffer::copy(nal_unit));
            stored_data.parameters = parameters;
            stored_data.nal_unit = move(bytes);
            return true;
        }

        auto bytes = TRY(ByteBuffer::copy(nal_unit));
        auto index = static_cast<u16>(entries.size());
        TRY(entries.try_append(Entry { parameters, move(bytes) }));
        indices[id] = index;
        return true;
    };

    switch (nal_unit[0] & NAL_UNIT_TYPE_MASK) {
    case SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE: {
        auto parameters = parse_sequence_parameter_set(nal_unit);
        if (!parameters.has_value())
            return Error::from_string_literal("Invalid H.264 sequence parameter set");
        return store(m_sequence, m_sequence_indices, parameters->seq_parameter_set_id, *parameters, nal_unit);
    }
    case PICTURE_PARAMETER_SET_NAL_UNIT_TYPE: {
        auto parameters = parse_picture_parameter_set(nal_unit);
        if (!parameters.has_value())
            return Error::from_string_literal("Invalid H.264 picture parameter set");
        return store(m_picture, m_picture_indices, parameters->pic_parameter_set_id, *parameters, nal_unit);
    }
    default:
        return false;
    }
}

Optional<H264::ParameterSets> H264::parse_parameter_sets_from_configuration_record(ReadonlyBytes record)
{
    BitReader reader { record };
    if (reader.read_bits<u8>(8) != 1) // configurationVersion
        return {};

    reader.skip_bits(8); // AVCProfileIndication
    reader.skip_bits(8); // profile_compatibility
    reader.skip_bits(8); // AVCLevelIndication
    reader.skip_bits(6); // Reserved

    ParameterSets parameter_sets;
    parameter_sets.nal_unit_length_size = reader.read_bits<u8>(2) + 1;
    // ISO/IEC 14496-15 does not define a three-byte length prefix.
    if (parameter_sets.nal_unit_length_size == 3)
        return {};
    reader.skip_bits(3); // Reserved

    auto sequence_parameter_set_count = reader.read_bits<u8>(5);
    if (reader.has_overrun())
        return {};

    VERIFY(reader.bit_position() % 8 == 0);
    auto remaining_data = record.slice(reader.bit_position() / 8);

    auto read_into = [&](Vector<ReadonlyBytes, 2>& sets, u8 count, u8 nal_unit_type) {
        NALUnitIterator iterator { remaining_data, CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE };
        for (u8 index = 0; index < count; index++) {
            auto nal_unit = iterator.next();
            if (!nal_unit.has_value())
                return false;
            if (((*nal_unit)[0] & NAL_UNIT_TYPE_MASK) == nal_unit_type)
                sets.append(*nal_unit);
        }
        remaining_data = iterator.remaining_data();
        return true;
    };

    if (!read_into(parameter_sets.sequence, sequence_parameter_set_count, SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE))
        return {};

    // A record may end after its sequence parameter sets, but a stated count of picture sets has to be readable.
    if (!remaining_data.is_empty()) {
        auto picture_parameter_set_count = remaining_data[0];
        remaining_data = remaining_data.slice(1);
        if (!read_into(parameter_sets.picture, picture_parameter_set_count, PICTURE_PARAMETER_SET_NAL_UNIT_TYPE))
            return {};
    }

    return parameter_sets;
}

// profile_idc 66, Baseline and Constrained Baseline.
static constexpr Array<u8, 42> BASELINE_CONFIGURATION_RECORD {
    0x01, 0x42, 0xc0, 0x28, 0xff, 0xe1, 0x00, 0x1a, 0x67, 0x42, 0xc0, 0x28, 0xd9, 0x00, 0x78, 0x02, 0x27, 0xe5,
    0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x60, 0xc9, 0x20, 0x01, 0x00,
    0x05, 0x68, 0xcb, 0x83, 0xcb, 0x20
};

// profile_idc 77, Main.
static constexpr Array<u8, 42> MAIN_CONFIGURATION_RECORD {
    0x01, 0x4d, 0x40, 0x28, 0xff, 0xe1, 0x00, 0x1a, 0x67, 0x4d, 0x40, 0x28, 0xec, 0xa0, 0x3c, 0x01, 0x13, 0xf2,
    0xe0, 0x22, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x64, 0x1e, 0x30, 0x63, 0x2c, 0x01, 0x00,
    0x05, 0x68, 0xeb, 0xe3, 0xcb, 0x20
};

// profile_idc 100, High.
static constexpr Array<u8, 48> HIGH_CONFIGURATION_RECORD {
    0x01, 0x64, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1b, 0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27,
    0xe5, 0xc0, 0x44, 0x00, 0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x3c, 0x60, 0xc6, 0x58, 0x01,
    0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd, 0xf8, 0xf8, 0x00
};

// profile_idc 110, High 10.
static constexpr Array<u8, 48> HIGH_10_CONFIGURATION_RECORD {
    0x01, 0x6e, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1b, 0x67, 0x6e, 0x00, 0x28, 0xa6, 0xcd, 0x94, 0x07, 0x80, 0x22,
    0x7e, 0x5c, 0x04, 0x40, 0x00, 0x00, 0x03, 0x00, 0x40, 0x00, 0x00, 0x0c, 0x83, 0xc6, 0x0c, 0x65, 0x80, 0x01,
    0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfd, 0xfa, 0xfa, 0x00
};

// profile_idc 122, High 4:2:2.
static constexpr Array<u8, 49> HIGH_4_2_2_CONFIGURATION_RECORD {
    0x01, 0x7a, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1c, 0x67, 0x7a, 0x00, 0x28, 0xb6, 0xcd, 0x94, 0x07, 0x80, 0x22,
    0x7e, 0x27, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x83, 0x19, 0x60,
    0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0, 0xfe, 0xfa, 0xfa, 0x00
};

// profile_idc 244, High 4:4:4 Predictive.
static constexpr Array<u8, 49> HIGH_4_4_4_CONFIGURATION_RECORD {
    0x01, 0xf4, 0x00, 0x28, 0xff, 0xe1, 0x00, 0x1c, 0x67, 0xf4, 0x00, 0x28, 0x90, 0xd9, 0xb2, 0x80, 0xf0, 0x04,
    0x4f, 0xc4, 0xe0, 0x22, 0x00, 0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x64, 0x1e, 0x30, 0x63, 0x2c,
    0x01, 0x00, 0x06, 0x68, 0xeb, 0xe3, 0xc4, 0x48, 0x44, 0xff, 0xfa, 0xfa, 0x00
};

// ITU-T H.264 (08/2024), 7.3.2.1.1: the SPS syntax depends on profile_idc only through whether the chroma format
// fields are present, so a captured record stands in for any profile with the same presence once its profile is
// rewritten, in both the record header and the SPS.
template<size_t N>
static constexpr Array<u8, N> record_with_profile(Array<u8, N> record, u8 profile_idc, u8 constraint_set_flags)
{
    record[1] = profile_idc;
    record[2] = constraint_set_flags;
    record[9] = profile_idc;
    record[10] = constraint_set_flags;
    return record;
}

// profile_idc 88, Extended (A.2.3).
static constexpr auto EXTENDED_CONFIGURATION_RECORD = record_with_profile(MAIN_CONFIGURATION_RECORD, 88, 0);

// profile_idc 44, CAVLC 4:4:4 Intra (A.2.11), which 7.4.2.1.1 requires to set constraint_set3_flag.
static constexpr auto CAVLC_4_4_4_INTRA_CONFIGURATION_RECORD = record_with_profile(HIGH_4_4_4_CONFIGURATION_RECORD, 44, 0x10);

// profile_idc 83, Scalable Baseline (F.10.1.1).
static constexpr auto SCALABLE_BASELINE_CONFIGURATION_RECORD = record_with_profile(HIGH_CONFIGURATION_RECORD, 83, 0);

// profile_idc 86, Scalable High (F.10.1.2).
static constexpr auto SCALABLE_HIGH_CONFIGURATION_RECORD = record_with_profile(HIGH_CONFIGURATION_RECORD, 86, 0);

// profile_idc 118, Multiview High (G.10.1.1).
static constexpr auto MULTIVIEW_HIGH_CONFIGURATION_RECORD = record_with_profile(HIGH_CONFIGURATION_RECORD, 118, 0);

// profile_idc 128, Stereo High (G.10.1.2).
static constexpr auto STEREO_HIGH_CONFIGURATION_RECORD = record_with_profile(HIGH_CONFIGURATION_RECORD, 128, 0);

// ITU-T H.264 (08/2024), 7.4.2.1.1: "constraint_set0_flag equal to 1 indicates that the coded video sequence obeys
// all constraints specified in clause A.2.1", the Baseline profile, with constraint_set1_flag saying the same of
// A.2.2, Main. A stream stating so can be decoded by a decoder for that profile, whatever profile it names.
Optional<H264::Profile> H264::Parameters::profile() const
{
    static constexpr u8 CONSTRAINT_SET0_FLAG = 0x80;
    static constexpr u8 CONSTRAINT_SET1_FLAG = 0x40;

    Optional<Profile> profile;
    switch (profile_idc) {
    case 66:
        profile = Profile::Baseline;
        break;
    case 77:
        profile = Profile::Main;
        break;
    case 88:
        profile = Profile::Extended;
        break;
    case 100:
        profile = Profile::High;
        break;
    case 110:
        profile = Profile::High10;
        break;
    case 122:
        profile = Profile::High422;
        break;
    case 244:
        profile = Profile::High444;
        break;
    case 44:
        profile = Profile::CAVLC444Intra;
        break;
    case 83:
        profile = Profile::ScalableBaseline;
        break;
    case 86:
        profile = Profile::ScalableHigh;
        break;
    case 118:
        profile = Profile::MultiviewHigh;
        break;
    case 128:
        profile = Profile::StereoHigh;
        break;
    default:
        break;
    }

    // NB: constraint_set2_flag names the Extended profile, whose streams only an Extended decoder is required to
    // accept (A.2.3), so the named profile is the safer answer.
    if ((constraint_set_flags & CONSTRAINT_SET1_FLAG) != 0 && (!profile.has_value() || *profile > Profile::Main))
        profile = Profile::Main;
    if ((constraint_set_flags & CONSTRAINT_SET0_FLAG) != 0 && (!profile.has_value() || *profile > Profile::Baseline))
        profile = Profile::Baseline;
    return profile;
}

ReadonlyBytes H264::representative_configuration_record_for_profile(Profile profile)
{
    switch (profile) {
    case Profile::Baseline:
        return BASELINE_CONFIGURATION_RECORD;
    case Profile::Main:
        return MAIN_CONFIGURATION_RECORD;
    case Profile::Extended:
        return EXTENDED_CONFIGURATION_RECORD;
    case Profile::High:
        return HIGH_CONFIGURATION_RECORD;
    case Profile::High10:
        return HIGH_10_CONFIGURATION_RECORD;
    case Profile::High422:
        return HIGH_4_2_2_CONFIGURATION_RECORD;
    case Profile::High444:
        return HIGH_4_4_4_CONFIGURATION_RECORD;
    case Profile::CAVLC444Intra:
        return CAVLC_4_4_4_INTRA_CONFIGURATION_RECORD;
    case Profile::ScalableBaseline:
        return SCALABLE_BASELINE_CONFIGURATION_RECORD;
    case Profile::ScalableHigh:
        return SCALABLE_HIGH_CONFIGURATION_RECORD;
    case Profile::MultiviewHigh:
        return MULTIVIEW_HIGH_CONFIGURATION_RECORD;
    case Profile::StereoHigh:
        return STEREO_HIGH_CONFIGURATION_RECORD;
    }
    VERIFY_NOT_REACHED();
}

H264::Parameters H264::canonical_parameters_for_profile(Profile profile)
{
    auto profile_idc = [profile]() -> u8 {
        switch (profile) {
        case Profile::Baseline:
            return 66;
        case Profile::Main:
            return 77;
        case Profile::Extended:
            return 88;
        case Profile::High:
            return 100;
        case Profile::High10:
            return 110;
        case Profile::High422:
            return 122;
        case Profile::High444:
            return 244;
        case Profile::CAVLC444Intra:
            return 44;
        case Profile::ScalableBaseline:
            return 83;
        case Profile::ScalableHigh:
            return 86;
        case Profile::MultiviewHigh:
            return 118;
        case Profile::StereoHigh:
            return 128;
        }
        VERIFY_NOT_REACHED();
    }();
    return Parameters { .profile_idc = profile_idc, .constraint_set_flags = 0, .level_idc = 0 };
}

}

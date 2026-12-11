/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <AK/QuickSort.h>
#include <LibMediaCodecs/BitReader.h>
#include <LibMediaCodecs/Codecs/CodecString.h>
#include <LibMediaCodecs/Codecs/DolbyVision.h>
#include <LibMediaCodecs/Codecs/H265.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/RBSPBitReader.h>
#include <LibMediaCodecs/Codecs/SupplementalEnhancementInformation.h>

namespace Media::Codecs {

static constexpr size_t NAL_UNIT_HEADER_SIZE = 2;
static constexpr u8 VIDEO_PARAMETER_SET_NAL_UNIT_TYPE = 32;
static constexpr u8 SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE = 33;
static constexpr u8 PICTURE_PARAMETER_SET_NAL_UNIT_TYPE = 34;
static constexpr u8 LAST_CODED_SLICE_NAL_UNIT_TYPE = 31;
static constexpr u8 FIRST_IRAP_NAL_UNIT_TYPE = 16;
static constexpr u8 LAST_IRAP_NAL_UNIT_TYPE = 23;
static constexpr u8 FIRST_RASL_NAL_UNIT_TYPE = 8;
static constexpr u8 LAST_RASL_NAL_UNIT_TYPE = 9;
static constexpr u8 FIRST_BLA_NAL_UNIT_TYPE = 16;
static constexpr u8 LAST_BLA_NAL_UNIT_TYPE = 18;
static constexpr u8 CRA_NAL_UNIT_TYPE = 21;
static constexpr u8 LAST_IDR_NAL_UNIT_TYPE = 20;
static constexpr u8 END_OF_SEQUENCE_NAL_UNIT_TYPE = 36;
static constexpr u8 END_OF_BITSTREAM_NAL_UNIT_TYPE = 37;
static constexpr u8 PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE = 39;
// Dolby Vision puts its RPUs in the first of the unspecified NAL unit types.
static constexpr u8 DOLBY_VISION_REFERENCE_PROCESSING_UNIT_NAL_UNIT_TYPE = 62;
static constexpr u8 MAXIMUM_REORDER_FRAME_COUNT = 16;

Optional<H265::Parameters> H265::parse_codec_parameters(GenericLexer& lexer)
{
    if (!lexer.consume_specific('.'))
        return {};

    Parameters parameters {};
    if (lexer.next_is(is_any_of("ABC"sv)))
        parameters.profile_space = lexer.consume() - 'A' + 1;

    auto profile_idc = lexer.consume_while(is_ascii_digit);
    if (profile_idc.is_empty() || profile_idc.length() > 2)
        return {};
    auto maybe_profile_idc = profile_idc.to_number<u8>(TrimWhitespace::No);
    if (!maybe_profile_idc.has_value() || *maybe_profile_idc > 31)
        return {};
    parameters.profile_idc = *maybe_profile_idc;

    if (!lexer.consume_specific('.'))
        return {};

    auto profile_compatibility_flags = lexer.consume_while(is_ascii_hex_digit);
    if (profile_compatibility_flags.is_empty() || profile_compatibility_flags.length() > 8)
        return {};
    auto maybe_profile_compatibility_flags = profile_compatibility_flags.to_number<u32>(TrimWhitespace::No, 16);
    if (!maybe_profile_compatibility_flags.has_value())
        return {};
    parameters.profile_compatibility_flags = *maybe_profile_compatibility_flags;

    if (!lexer.consume_specific('.'))
        return {};

    if (!lexer.next_is(is_any_of("LH"sv)))
        return {};
    parameters.tier_flag = lexer.consume() == 'H';

    auto level_idc = lexer.consume_while(is_ascii_digit);
    if (level_idc.is_empty() || level_idc.length() > 3)
        return {};
    auto maybe_level_idc = level_idc.to_number<u8>(TrimWhitespace::No);
    if (!maybe_level_idc.has_value())
        return {};
    parameters.level_idc = *maybe_level_idc;

    for (size_t index = 0; lexer.consume_specific('.'); index++) {
        if (index == parameters.constraint_indicator_flags.size())
            return {};
        auto digits = lexer.consume_while(is_ascii_hex_digit);
        if (digits.is_empty() || digits.length() > 2)
            return {};
        auto flag = digits.to_number<u8>(TrimWhitespace::No, 16);
        if (!flag.has_value())
            return {};
        parameters.constraint_indicator_flags[index] = *flag;
    }

    if (!lexer.is_eof())
        return {};
    return parameters;
}

// Parameters holds the flags indexed by profile, where general_profile_compatibility_flag[i] is bit i.
static u32 reverse_profile_compatibility_flag_bits(u32 flags)
{
    u32 reversed = 0;
    for (size_t bit = 0; bit < 32; bit++)
        reversed |= ((flags >> bit) & 1) << (31 - bit);
    return reversed;
}

// ITU-T H.265 (07/2024), 7.3.3: the general part of profile_tier_level(), which a configuration record stores the same way.
template<typename Reader>
static H265::Parameters read_general_profile_tier_level(Reader& reader)
{
    H265::Parameters parameters {};
    parameters.profile_space = reader.template read_bits<u8>(2);
    parameters.tier_flag = reader.read_bit();
    parameters.profile_idc = reader.template read_bits<u8>(5);
    parameters.profile_compatibility_flags = reverse_profile_compatibility_flag_bits(reader.template read_bits<u32>(32));
    for (auto& constraint_indicator_flag : parameters.constraint_indicator_flags)
        constraint_indicator_flag = reader.template read_bits<u8>(8);
    parameters.level_idc = reader.template read_bits<u8>(8);
    return parameters;
}

Optional<H265::Parameters> H265::parse_configuration_record(ReadonlyBytes record)
{
    BitReader reader { record };

    auto version = reader.read_bits<u8>(8);
    if (version != 1)
        return {};

    auto parameters = read_general_profile_tier_level(reader);

    if (reader.has_overrun())
        return {};
    return parameters;
}

// ITU-T H.265 (07/2024), 7.3.1.2: nal_unit_header().
Optional<H265::NALUnitHeader> H265::parse_nal_unit_header(ReadonlyBytes nal_unit)
{
    if (nal_unit.size() < NAL_UNIT_HEADER_SIZE)
        return {};
    if ((nal_unit[0] & 0x80) != 0) // forbidden_zero_bit
        return {};
    auto temporal_id_plus1 = nal_unit[1] & 0x07;
    // ITU-T H.265 (07/2024), 7.4.2.2: nuh_temporal_id_plus1 shall not be equal to 0.
    if (temporal_id_plus1 == 0)
        return {};

    return NALUnitHeader {
        .nal_unit_type = static_cast<u8>((nal_unit[0] >> 1) & 0x3f),
        .nuh_layer_id = static_cast<u8>(((nal_unit[0] & 0x01) << 5) | (nal_unit[1] >> 3)),
        .temporal_id = static_cast<u8>(temporal_id_plus1 - 1),
    };
}

// ITU-T H.265 (07/2024), Table 7-1: nal_unit_type 0 through 31 carry coded slice segments.
bool H265::is_coded_slice(NALUnitHeader const& header)
{
    return header.nal_unit_type <= LAST_CODED_SLICE_NAL_UNIT_TYPE;
}

// ITU-T H.265 (07/2024), 7.4.2.2: the even types below the IRAP range are the sub-layer non-reference pictures.
bool H265::is_sub_layer_non_reference(NALUnitHeader const& header)
{
    return header.nal_unit_type < FIRST_IRAP_NAL_UNIT_TYPE && header.nal_unit_type % 2 == 0;
}

// ITU-T H.265 (07/2024), Table 7-1.
bool H265::is_parameter_set(NALUnitHeader const& header)
{
    return header.nal_unit_type >= VIDEO_PARAMETER_SET_NAL_UNIT_TYPE && header.nal_unit_type <= PICTURE_PARAMETER_SET_NAL_UNIT_TYPE;
}

// ITU-T H.265 (07/2024), 3.73: every VCL NAL unit of an IRAP picture is in the range BLA_W_LP to RSV_IRAP_VCL23.
bool H265::is_random_access_point(NALUnitHeader const& header)
{
    return header.nal_unit_type >= FIRST_IRAP_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_IRAP_NAL_UNIT_TYPE;
}

// ITU-T H.265 (07/2024), 3.126: every VCL NAL unit of a RASL picture is one of these two types.
bool H265::is_random_access_skipped_leading(NALUnitHeader const& header)
{
    return header.nal_unit_type >= FIRST_RASL_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_RASL_NAL_UNIT_TYPE;
}

// ITU-T H.265 (07/2024), 3.126: all RASL pictures are leading pictures of an associated BLA or CRA picture.
bool H265::has_random_access_skipped_leading_pictures(NALUnitHeader const& header)
{
    auto is_broken_link_access = header.nal_unit_type >= FIRST_BLA_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_BLA_NAL_UNIT_TYPE;
    return is_broken_link_access || header.nal_unit_type == CRA_NAL_UNIT_TYPE;
}

static ColorMetadata high_dynamic_range_metadata_of_dolby_vision_nal_unit(ReadonlyBytes nal_unit)
{
    Vector<u8, 1024> rpu;
    Codecs::RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    while (reader.remaining_byte_count() > 0) {
        auto byte = reader.read_bits<u8>(8);
        if (reader.has_overrun())
            break;
        if (rpu.try_append(byte).is_error())
            return {};
    }

    ColorMetadata metadata;
    metadata.maximum_scene_luminance = dolby_vision_maximum_scene_luminance(rpu);
    return metadata;
}

// ITU-T H.265 (07/2024), Table 7-1: BLA_W_LP through IDR_N_LP.
bool H265::begins_coded_video_sequence(NALUnitHeader const& header)
{
    return header.nuh_layer_id == 0 && header.nal_unit_type >= FIRST_BLA_NAL_UNIT_TYPE && header.nal_unit_type <= LAST_IDR_NAL_UNIT_TYPE;
}

bool H265::ends_coded_video_sequence(NALUnitHeader const& header)
{
    return header.nal_unit_type == END_OF_SEQUENCE_NAL_UNIT_TYPE || header.nal_unit_type == END_OF_BITSTREAM_NAL_UNIT_TYPE;
}

ColorMetadata H265::high_dynamic_range_metadata_of_nal_unit(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header->nuh_layer_id != 0)
        return {};
    if (header->nal_unit_type == PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE)
        return high_dynamic_range_metadata_of_sei_payload(nal_unit.slice(NAL_UNIT_HEADER_SIZE));
    if (header->nal_unit_type == DOLBY_VISION_REFERENCE_PROCESSING_UNIT_NAL_UNIT_TYPE)
        return high_dynamic_range_metadata_of_dolby_vision_nal_unit(nal_unit);
    return {};
}

// ITU-T H.265 (07/2024), 7.3.2.1: vps_max_layers_minus1 is the six bits after the two flags that follow the set's ID,
// which puts it across the first two bytes of the payload. 7.4.2.2: nuh_temporal_id_plus1 is never 0, so neither
// byte can need an emulation prevention byte.
static constexpr size_t VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET = NAL_UNIT_HEADER_SIZE;
static constexpr u8 LAYER_COUNT_MASK_IN_FIRST_BYTE = 0x03;
static constexpr u8 LAYER_COUNT_MASK_IN_SECOND_BYTE = 0xf0;

bool H265::video_parameter_set_declares_enhancement_layers(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header.value().nal_unit_type != VIDEO_PARAMETER_SET_NAL_UNIT_TYPE)
        return false;
    if (nal_unit.size() < VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 2)
        return false;
    auto first_byte = nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET];
    auto second_byte = nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 1];
    return (first_byte & LAYER_COUNT_MASK_IN_FIRST_BYTE) != 0 || (second_byte & LAYER_COUNT_MASK_IN_SECOND_BYTE) != 0;
}

void H265::restrict_video_parameter_set_to_base_layer(Bytes nal_unit)
{
    if (!video_parameter_set_declares_enhancement_layers(nal_unit))
        return;
    nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET] &= static_cast<u8>(~LAYER_COUNT_MASK_IN_FIRST_BYTE);
    nal_unit[VIDEO_PARAMETER_SET_LAYER_COUNT_OFFSET + 1] &= static_cast<u8>(~LAYER_COUNT_MASK_IN_SECOND_BYTE);
}

ErrorOr<Optional<ByteBuffer>> H265::BaseLayerRestriction::restricted_configuration(ReadonlyBytes configuration_record)
{
    auto sets = parse_parameter_sets_from_configuration_record(configuration_record);
    if (!sets.has_value())
        return OptionalNone {};
    m_nal_unit_length_size = sets.value().nal_unit_length_size;
    if (!any_of(sets.value().video, video_parameter_set_declares_enhancement_layers))
        return OptionalNone {};
    auto restricted_record = TRY(ByteBuffer::copy(configuration_record));
    for (auto nal_unit : sets.value().video) {
        auto offset = static_cast<size_t>(nal_unit.data() - configuration_record.data());
        restrict_video_parameter_set_to_base_layer(restricted_record.bytes().slice(offset, nal_unit.size()));
    }
    return restricted_record;
}

static ErrorOr<Optional<ByteBuffer>> restricted_frame_data(ReadonlyBytes frame_data, u8 nal_unit_length_size)
{
    Optional<ByteBuffer> restricted_data;
    NALUnitIterator iterator { frame_data, nal_unit_length_size };
    for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next()) {
        if (!H265::video_parameter_set_declares_enhancement_layers(nal_unit.value()))
            continue;
        if (!restricted_data.has_value())
            restricted_data = TRY(ByteBuffer::copy(frame_data));
        auto offset = static_cast<size_t>(nal_unit.value().data() - frame_data.data());
        H265::restrict_video_parameter_set_to_base_layer(restricted_data.value().bytes().slice(offset, nal_unit.value().size()));
    }
    return restricted_data;
}

ErrorOr<Optional<CodedFrame>> H265::BaseLayerRestriction::restricted_frame(CodedFrame const& frame)
{
    auto configuration = frame.new_codec_configuration();
    Optional<ByteBuffer> restricted_configuration;
    if (configuration.has_value())
        restricted_configuration = TRY(this->restricted_configuration(configuration.value()));
    auto restricted_data = TRY(restricted_frame_data(frame.data(), m_nal_unit_length_size));
    if (!restricted_configuration.has_value() && !restricted_data.has_value())
        return OptionalNone {};

    auto data = frame.data();
    if (restricted_data.has_value())
        data = restricted_data.value().bytes();
    if (restricted_configuration.has_value())
        configuration = restricted_configuration.value().bytes();
    Optional<FixedArray<u8>> new_codec_configuration;
    if (configuration.has_value())
        new_codec_configuration = TRY(FixedArray<u8>::create(configuration.value()));
    return frame.with_data(TRY(FixedArray<u8>::create(data)), move(new_codec_configuration));
}

Optional<Gfx::AlphaType> H265::alpha_type_of_nal_unit(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header.value().nal_unit_type != PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE)
        return {};
    return alpha_type_of_sei_payload(nal_unit.slice(NAL_UNIT_HEADER_SIZE));
}

// ITU-T H.265 (07/2024), 7.3.3: the spec notes that the constraint flag branches do not affect the structure's
// width, so reaching what follows the general part only takes counting bits.
static void skip_sub_layer_profile_tier_levels(RBSPBitReader& reader, u8 max_sub_layers_minus1)
{
    static constexpr size_t SUB_LAYER_PROFILE_BIT_COUNT = 88;
    static constexpr size_t SUB_LAYER_LEVEL_BIT_COUNT = 8;

    if (max_sub_layers_minus1 == 0)
        return;

    Array<bool, 7> profile_present {};
    Array<bool, 7> level_present {};
    for (u8 index = 0; index < max_sub_layers_minus1; index++) {
        profile_present[index] = reader.read_bit();
        level_present[index] = reader.read_bit();
    }
    reader.skip_bits(2 * static_cast<size_t>(8u - max_sub_layers_minus1)); // reserved_zero_2bits

    for (u8 index = 0; index < max_sub_layers_minus1; index++) {
        if (profile_present[index])
            reader.skip_bits(SUB_LAYER_PROFILE_BIT_COUNT);
        if (level_present[index])
            reader.skip_bits(SUB_LAYER_LEVEL_BIT_COUNT);
    }
}

// ITU-T H.265 (07/2024), 7.3.2.1: video_parameter_set_rbsp(), whose first element is all we track.
Optional<H265::VideoParameterSet> H265::parse_video_parameter_set(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header->nal_unit_type != VIDEO_PARAMETER_SET_NAL_UNIT_TYPE)
        return {};

    RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    auto vps_video_parameter_set_id = reader.read_bits<u8>(4);
    if (reader.has_overrun())
        return {};
    return VideoParameterSet { .vps_video_parameter_set_id = vps_video_parameter_set_id };
}

// ITU-T H.265 (07/2024), 7.3.4: scaling_list_data()
static void skip_scaling_list_data(RBSPBitReader& reader)
{
    for (u32 size_id = 0; size_id < 4; size_id++) {
        for (u32 matrix_id = 0; matrix_id < 6; matrix_id += size_id == 3 ? 3 : 1) {
            auto scaling_list_pred_mode_flag = reader.read_bit();
            if (!scaling_list_pred_mode_flag) {
                reader.read_unsigned_exp_golomb(); // scaling_list_pred_matrix_id_delta
                continue;
            }
            auto coefficient_count = min(64u, 1u << (4 + (size_id << 1)));
            if (size_id > 1)
                reader.read_signed_exp_golomb(); // scaling_list_dc_coef_minus8
            for (u32 index = 0; index < coefficient_count; index++)
                reader.read_signed_exp_golomb(); // scaling_list_delta_coef
        }
    }
}

static constexpr u32 MAXIMUM_SHORT_TERM_REFERENCE_PICTURE_SET_COUNT = 64;
static constexpr u32 MAXIMUM_DECODED_PICTURE_BUFFER_SIZE = 16;

struct ShortTermReferencePictureSet {
    Vector<i32, MAXIMUM_DECODED_PICTURE_BUFFER_SIZE> negative_picture_order_count_deltas;
    Vector<i32, MAXIMUM_DECODED_PICTURE_BUFFER_SIZE> positive_picture_order_count_deltas;
};

// ITU-T H.265 (07/2024), 7.3.7: st_ref_pic_set(stRpsIdx), as it appears in a sequence parameter set.
// Only the picture order count deltas are kept, since a later set can be predicted from them.
static Optional<ShortTermReferencePictureSet> parse_short_term_reference_picture_set(RBSPBitReader& reader, ReadonlySpan<ShortTermReferencePictureSet> previous_sets)
{
    ShortTermReferencePictureSet result;

    auto inter_ref_pic_set_prediction_flag = !previous_sets.is_empty() && reader.read_bit();
    if (inter_ref_pic_set_prediction_flag) {
        auto delta_rps_sign = reader.read_bit();
        auto abs_delta_rps_minus1 = reader.read_unsigned_exp_golomb();
        // ITU-T H.265 (07/2024), 7.4.8: abs_delta_rps_minus1 is in 0 to 2^15 - 1.
        if (reader.has_overrun() || abs_delta_rps_minus1 > 0x7FFF)
            return {};
        // In a sequence parameter set, delta_idx_minus1 is absent and inferred to be 0, so the set predicts from the
        // one before it.
        auto const& reference = previous_sets.last();
        auto delta_rps = (1 - 2 * static_cast<i32>(delta_rps_sign)) * static_cast<i32>(abs_delta_rps_minus1 + 1);

        auto reference_negative_count = reference.negative_picture_order_count_deltas.size();
        auto reference_positive_count = reference.positive_picture_order_count_deltas.size();
        auto reference_delta_count = reference_negative_count + reference_positive_count;
        Vector<bool, MAXIMUM_DECODED_PICTURE_BUFFER_SIZE + 1> use_delta_flags;
        for (size_t j = 0; j <= reference_delta_count; j++) {
            auto used_by_curr_pic_flag = reader.read_bit();
            // When use_delta_flag[ j ] is not present, its value is inferred to be equal to 1.
            auto use_delta_flag = used_by_curr_pic_flag || reader.read_bit();
            use_delta_flags.append(use_delta_flag);
        }

        // ITU-T H.265 (07/2024), 7.4.8: the derivation of DeltaPocS0 and DeltaPocS1 for a predicted set.
        auto& negative = result.negative_picture_order_count_deltas;
        auto& positive = result.positive_picture_order_count_deltas;
        auto append_if_room = [](auto& deltas, i32 delta) {
            if (deltas.size() >= MAXIMUM_DECODED_PICTURE_BUFFER_SIZE)
                return false;
            deltas.append(delta);
            return true;
        };
        for (auto j = static_cast<ssize_t>(reference_positive_count) - 1; j >= 0; j--) {
            auto delta = reference.positive_picture_order_count_deltas[j] + delta_rps;
            if (delta < 0 && use_delta_flags[reference_negative_count + j] && !append_if_room(negative, delta))
                return {};
        }
        if (delta_rps < 0 && use_delta_flags[reference_delta_count] && !append_if_room(negative, delta_rps))
            return {};
        for (size_t j = 0; j < reference_negative_count; j++) {
            auto delta = reference.negative_picture_order_count_deltas[j] + delta_rps;
            if (delta < 0 && use_delta_flags[j] && !append_if_room(negative, delta))
                return {};
        }

        for (auto j = static_cast<ssize_t>(reference_negative_count) - 1; j >= 0; j--) {
            auto delta = reference.negative_picture_order_count_deltas[j] + delta_rps;
            if (delta > 0 && use_delta_flags[j] && !append_if_room(positive, delta))
                return {};
        }
        if (delta_rps > 0 && use_delta_flags[reference_delta_count] && !append_if_room(positive, delta_rps))
            return {};
        for (size_t j = 0; j < reference_positive_count; j++) {
            auto delta = reference.positive_picture_order_count_deltas[j] + delta_rps;
            if (delta > 0 && use_delta_flags[reference_negative_count + j] && !append_if_room(positive, delta))
                return {};
        }
        return result;
    }

    auto num_negative_pics = reader.read_unsigned_exp_golomb();
    auto num_positive_pics = reader.read_unsigned_exp_golomb();
    if (reader.has_overrun() || num_negative_pics > MAXIMUM_DECODED_PICTURE_BUFFER_SIZE || num_positive_pics > MAXIMUM_DECODED_PICTURE_BUFFER_SIZE - num_negative_pics)
        return {};
    // ITU-T H.265 (07/2024), 7.4.8: the derivation of DeltaPocS0 and DeltaPocS1 for an explicit set.
    i32 picture_order_count = 0;
    for (u32 index = 0; index < num_negative_pics; index++) {
        auto delta_poc_s0_minus1 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1); // used_by_curr_pic_s0_flag
        if (reader.has_overrun() || delta_poc_s0_minus1 > 0x7FFF)
            return {};
        picture_order_count -= static_cast<i32>(delta_poc_s0_minus1 + 1);
        result.negative_picture_order_count_deltas.append(picture_order_count);
    }
    picture_order_count = 0;
    for (u32 index = 0; index < num_positive_pics; index++) {
        auto delta_poc_s1_minus1 = reader.read_unsigned_exp_golomb();
        reader.skip_bits(1); // used_by_curr_pic_s1_flag
        if (reader.has_overrun() || delta_poc_s1_minus1 > 0x7FFF)
            return {};
        picture_order_count += static_cast<i32>(delta_poc_s1_minus1 + 1);
        result.positive_picture_order_count_deltas.append(picture_order_count);
    }
    return result;
}

// ITU-T H.265 (07/2024), 7.3.2.2.1: seq_parameter_set_rbsp(), from log2_min_luma_coding_block_size_minus3 through the
// colour description in vui_parameters(). Returns the colour description, if the sequence parameter set states one.
static Optional<CodingIndependentCodePoints> parse_sequence_parameter_set_colour_description(RBSPBitReader& reader, u32 log2_max_pic_order_cnt_lsb_minus4)
{
    reader.read_unsigned_exp_golomb(); // log2_min_luma_coding_block_size_minus3
    reader.read_unsigned_exp_golomb(); // log2_diff_max_min_luma_coding_block_size
    reader.read_unsigned_exp_golomb(); // log2_min_luma_transform_block_size_minus2
    reader.read_unsigned_exp_golomb(); // log2_diff_max_min_luma_transform_block_size
    reader.read_unsigned_exp_golomb(); // max_transform_hierarchy_depth_inter
    reader.read_unsigned_exp_golomb(); // max_transform_hierarchy_depth_intra
    if (reader.read_bit()) {           // scaling_list_enabled_flag
        if (reader.read_bit())         // sps_scaling_list_data_present_flag
            skip_scaling_list_data(reader);
    }
    reader.skip_bits(1);                   // amp_enabled_flag
    reader.skip_bits(1);                   // sample_adaptive_offset_enabled_flag
    if (reader.read_bit()) {               // pcm_enabled_flag
        reader.skip_bits(4);               // pcm_sample_bit_depth_luma_minus1
        reader.skip_bits(4);               // pcm_sample_bit_depth_chroma_minus1
        reader.read_unsigned_exp_golomb(); // log2_min_pcm_luma_coding_block_size_minus3
        reader.read_unsigned_exp_golomb(); // log2_diff_max_min_pcm_luma_coding_block_size
        reader.skip_bits(1);               // pcm_loop_filter_disabled_flag
    }

    auto num_short_term_ref_pic_sets = reader.read_unsigned_exp_golomb();
    if (reader.has_overrun() || num_short_term_ref_pic_sets > MAXIMUM_SHORT_TERM_REFERENCE_PICTURE_SET_COUNT)
        return {};
    Vector<ShortTermReferencePictureSet> short_term_reference_picture_sets;
    for (u32 index = 0; index < num_short_term_ref_pic_sets; index++) {
        auto set = parse_short_term_reference_picture_set(reader, short_term_reference_picture_sets);
        if (!set.has_value())
            return {};
        short_term_reference_picture_sets.append(set.release_value());
    }

    if (reader.read_bit()) { // long_term_ref_pics_present_flag
        auto num_long_term_ref_pics_sps = reader.read_unsigned_exp_golomb();
        // ITU-T H.265 (07/2024), 7.4.3.2.1: num_long_term_ref_pics_sps is in 0 to 32.
        if (reader.has_overrun() || num_long_term_ref_pics_sps > 32)
            return {};
        for (u32 index = 0; index < num_long_term_ref_pics_sps; index++) {
            reader.skip_bits(log2_max_pic_order_cnt_lsb_minus4 + 4); // lt_ref_pic_poc_lsb_sps
            reader.skip_bits(1);                                     // used_by_curr_pic_lt_sps_flag
        }
    }
    reader.skip_bits(1);    // sps_temporal_mvp_enabled_flag
    reader.skip_bits(1);    // strong_intra_smoothing_enabled_flag
    if (!reader.read_bit()) // vui_parameters_present_flag
        return {};

    // ITU-T H.265 (07/2024), E.2.1: vui_parameters(), through matrix_coeffs.
    static constexpr u8 EXTENDED_SAMPLE_ASPECT_RATIO = 255;
    if (reader.read_bit()) { // aspect_ratio_info_present_flag
        if (reader.read_bits<u8>(8) == EXTENDED_SAMPLE_ASPECT_RATIO) {
            reader.skip_bits(16); // sar_width
            reader.skip_bits(16); // sar_height
        }
    }
    if (reader.read_bit())   // overscan_info_present_flag
        reader.skip_bits(1); // overscan_appropriate_flag
    if (!reader.read_bit())  // video_signal_type_present_flag
        return {};
    reader.skip_bits(3); // video_format
    CodingIndependentCodePoints cicp;
    cicp.set_video_full_range_flag(reader.read_bit() ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio);
    if (reader.read_bit()) { // colour_description_present_flag
        cicp.set_color_primaries(color_primaries_from_code_point(reader.read_bits<u8>(8)));
        cicp.set_transfer_characteristics(transfer_characteristics_from_code_point(reader.read_bits<u8>(8)));
        cicp.set_matrix_coefficients(matrix_coefficients_from_code_point(reader.read_bits<u8>(8)));
    }
    if (reader.has_overrun())
        return {};
    return cicp;
}

// ITU-T H.265 (07/2024), 7.3.2.2.1: seq_parameter_set_rbsp(), through the colour description in vui_parameters().
Optional<H265::SequenceParameterSet> H265::parse_sequence_parameter_set(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header->nal_unit_type != SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE)
        return {};

    RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    auto sps_video_parameter_set_id = reader.read_bits<u8>(4);
    auto sps_max_sub_layers_minus1 = reader.read_bits<u8>(3);
    auto sps_temporal_id_nesting_flag = reader.read_bit();
    // ITU-T H.265 (07/2024), 7.4.3.2.1: sps_max_sub_layers_minus1 is in the range 0 to 6.
    if (reader.has_overrun() || sps_max_sub_layers_minus1 > 6)
        return {};

    auto parameters = read_general_profile_tier_level(reader);
    skip_sub_layer_profile_tier_levels(reader, sps_max_sub_layers_minus1);

    auto sps_seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    auto chroma_format_idc = reader.read_unsigned_exp_golomb();
    auto separate_colour_plane_flag = false;
    if (chroma_format_idc == 3)
        separate_colour_plane_flag = reader.read_bit();
    auto pic_width_in_luma_samples = reader.read_unsigned_exp_golomb();
    auto pic_height_in_luma_samples = reader.read_unsigned_exp_golomb();
    u64 conf_win_left_offset = 0;
    u64 conf_win_right_offset = 0;
    u64 conf_win_top_offset = 0;
    u64 conf_win_bottom_offset = 0;
    if (reader.read_bit()) { // conformance_window_flag
        conf_win_left_offset = reader.read_unsigned_exp_golomb();
        conf_win_right_offset = reader.read_unsigned_exp_golomb();
        conf_win_top_offset = reader.read_unsigned_exp_golomb();
        conf_win_bottom_offset = reader.read_unsigned_exp_golomb();
    }
    // ITU-T H.265 (07/2024), 7.4.3.2.1: the conformance window is offset in units of SubWidthC and SubHeightC, which
    // Table 6-1 gives as 2 horizontally for 4:2:0 and 4:2:2, 2 vertically for 4:2:0, and 1 otherwise.
    auto chroma_array_type = separate_colour_plane_flag ? 0 : chroma_format_idc;
    u64 sub_width_c = chroma_array_type == 1 || chroma_array_type == 2 ? 2 : 1;
    u64 sub_height_c = chroma_array_type == 1 ? 2 : 1;
    u64 crop_width = sub_width_c * (conf_win_left_offset + conf_win_right_offset);
    u64 crop_height = sub_height_c * (conf_win_top_offset + conf_win_bottom_offset);
    // NB: The size is left unknown, rather than the parameter set rejected, when the window is out of range.
    auto window_is_in_range = crop_width < pic_width_in_luma_samples && crop_height < pic_height_in_luma_samples;
    auto bit_depth_luma_minus8 = reader.read_unsigned_exp_golomb();
    auto bit_depth_chroma_minus8 = reader.read_unsigned_exp_golomb();
    auto log2_max_pic_order_cnt_lsb_minus4 = reader.read_unsigned_exp_golomb();

    // ITU-T H.265 (07/2024), 7.4.3.2.1: the counts absent below the highest sub-layer are inferred from it, so the
    // last one coded is the one that bounds the whole stream.
    auto sub_layer_ordering_info_is_present = reader.read_bit();
    u32 sps_max_num_reorder_pics = 0;
    for (u8 index = sub_layer_ordering_info_is_present ? 0 : sps_max_sub_layers_minus1; index <= sps_max_sub_layers_minus1; index++) {
        reader.read_unsigned_exp_golomb(); // sps_max_dec_pic_buffering_minus1
        sps_max_num_reorder_pics = reader.read_unsigned_exp_golomb();
        reader.read_unsigned_exp_golomb(); // sps_max_latency_increase_plus1
    }

    // ITU-T H.265 (07/2024), 7.4.3.2.1: sps_seq_parameter_set_id is in 0 to 15, chroma_format_idc in 0 to 3,
    // bit_depth_luma_minus8 and bit_depth_chroma_minus8 in 0 to 8, and log2_max_pic_order_cnt_lsb_minus4 in 0 to 12.
    if (reader.has_overrun() || sps_seq_parameter_set_id > 15 || chroma_format_idc > 3 || bit_depth_luma_minus8 > 8 || bit_depth_chroma_minus8 > 8 || log2_max_pic_order_cnt_lsb_minus4 > 12)
        return {};

    // The fields up to here are all a decoder needs to be configured, so a colour description that cannot be read is
    // left unspecified rather than failing the whole set.
    auto cicp = parse_sequence_parameter_set_colour_description(reader, log2_max_pic_order_cnt_lsb_minus4).value_or({});

    return SequenceParameterSet {
        .parameters = parameters,
        .sps_seq_parameter_set_id = static_cast<u8>(sps_seq_parameter_set_id),
        .sps_video_parameter_set_id = sps_video_parameter_set_id,
        .sps_max_sub_layers_minus1 = sps_max_sub_layers_minus1,
        .sps_temporal_id_nesting_flag = sps_temporal_id_nesting_flag,
        .sps_max_num_reorder_pics = static_cast<u8>(min(sps_max_num_reorder_pics, static_cast<u32>(MAXIMUM_REORDER_FRAME_COUNT))),
        .chroma_format_idc = static_cast<u8>(chroma_format_idc),
        .bit_depth_luma = static_cast<u8>(bit_depth_luma_minus8 + 8),
        .bit_depth_chroma = static_cast<u8>(bit_depth_chroma_minus8 + 8),
        .pic_width_in_luma_samples = pic_width_in_luma_samples,
        .pic_height_in_luma_samples = pic_height_in_luma_samples,
        .width = window_is_in_range ? static_cast<u32>(pic_width_in_luma_samples - crop_width) : 0,
        .height = window_is_in_range ? static_cast<u32>(pic_height_in_luma_samples - crop_height) : 0,
        .cicp = cicp,
    };
}

// ITU-T H.265 (07/2024), 7.3.6.1: slice_segment_header(), through slice_pic_parameter_set_id.
Optional<u8> H265::picture_parameter_set_id_of_slice(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header->nuh_layer_id != 0 || !is_coded_slice(header.value()))
        return {};
    RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    reader.skip_bits(1); // first_slice_segment_in_pic_flag
    if (is_random_access_point(header.value()))
        reader.skip_bits(1); // no_output_of_prior_pics_flag
    auto slice_pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.265 (07/2024), 7.4.7.1: slice_pic_parameter_set_id is in the range 0 to 63.
    if (reader.has_overrun() || slice_pic_parameter_set_id > 63)
        return {};
    return static_cast<u8>(slice_pic_parameter_set_id);
}

// ITU-T H.265 (07/2024), 7.3.2.3.1: pic_parameter_set_rbsp(), whose two IDs open the payload.
Optional<H265::PictureParameterSet> H265::parse_picture_parameter_set(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value() || header->nal_unit_type != PICTURE_PARAMETER_SET_NAL_UNIT_TYPE)
        return {};

    RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    auto pps_pic_parameter_set_id = reader.read_unsigned_exp_golomb();
    auto pps_seq_parameter_set_id = reader.read_unsigned_exp_golomb();
    // ITU-T H.265 (07/2024), 7.4.3.3.1: pps_pic_parameter_set_id is in 0 to 63, pps_seq_parameter_set_id in 0 to 15.
    if (reader.has_overrun() || pps_pic_parameter_set_id > 63 || pps_seq_parameter_set_id > 15)
        return {};

    return PictureParameterSet {
        .pps_pic_parameter_set_id = static_cast<u8>(pps_pic_parameter_set_id),
        .pps_seq_parameter_set_id = static_cast<u8>(pps_seq_parameter_set_id),
    };
}

H265::ParameterSetStore::ParameterSetStore()
{
    m_video_indices.fill(ABSENT);
    m_sequence_indices.fill(ABSENT);
    m_picture_indices.fill(ABSENT);
}

H265::ParameterSetStore::StoredVPS const* H265::ParameterSetStore::video_parameter_set(u8 id) const
{
    if (id >= m_video_indices.size() || m_video_indices[id] == ABSENT)
        return nullptr;
    return &m_video[m_video_indices[id]];
}

H265::ParameterSetStore::StoredSPS const* H265::ParameterSetStore::sequence_parameter_set(u8 id) const
{
    if (id >= m_sequence_indices.size() || m_sequence_indices[id] == ABSENT)
        return nullptr;
    return &m_sequence[m_sequence_indices[id]];
}

H265::ParameterSetStore::StoredPPS const* H265::ParameterSetStore::picture_parameter_set(u8 id) const
{
    if (id >= m_picture_indices.size() || m_picture_indices[id] == ABSENT)
        return nullptr;
    return &m_picture[m_picture_indices[id]];
}

// ITU-T H.265 (07/2024), F.7.3.2.2.1: a sequence parameter set of a layer above the base layer may leave its format to
// the video parameter set, and then its ID follows sps_ext_or_max_sub_layers_minus1 of 7.
static Optional<u8> multi_layer_extension_sequence_parameter_set_id(ReadonlyBytes nal_unit)
{
    constexpr u8 multi_layer_extension_marker = 7;
    constexpr u32 maximum_sequence_parameter_set_id = 15;

    RBSPBitReader reader { nal_unit.slice(NAL_UNIT_HEADER_SIZE) };
    reader.skip_bits(4); // sps_video_parameter_set_id
    if (reader.read_bits<u8>(3) != multi_layer_extension_marker)
        return {};
    auto id = reader.read_unsigned_exp_golomb();
    if (reader.has_overrun() || id > maximum_sequence_parameter_set_id)
        return {};
    return static_cast<u8>(id);
}

ErrorOr<bool> H265::ParameterSetStore::apply_nal_unit(ReadonlyBytes nal_unit)
{
    auto header = parse_nal_unit_header(nal_unit);
    if (!header.has_value())
        return Error::from_string_literal("Invalid H.265 NAL unit header");
    if (header.value().nuh_layer_id != 0) {
        Optional<u8> id;
        if (header.value().nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE) {
            id = multi_layer_extension_sequence_parameter_set_id(nal_unit);
            if (auto parameters = parse_sequence_parameter_set(nal_unit); !id.has_value() && parameters.has_value())
                id = parameters.value().sps_seq_parameter_set_id;
        } else if (header.value().nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE) {
            if (auto parameters = parse_picture_parameter_set(nal_unit); parameters.has_value())
                id = parameters.value().pps_pic_parameter_set_id;
        }
        if (!id.has_value())
            return false;

        for (auto& set : m_enhancement_layer) {
            if (set.nal_unit_type != header.value().nal_unit_type || set.nuh_layer_id != header.value().nuh_layer_id || set.id != id.value())
                continue;
            if (set.nal_unit.bytes() == nal_unit)
                return false;
            set.nal_unit = TRY(ByteBuffer::copy(nal_unit));
            return true;
        }
        auto bytes = TRY(ByteBuffer::copy(nal_unit));
        TRY(m_enhancement_layer.try_append({ header.value().nal_unit_type, header.value().nuh_layer_id, id.value(), move(bytes) }));
        return true;
    }

    // ITU-T H.265 (07/2024), 7.4.2.4.1: Replace only the matching ID; retain other definitions.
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

    switch (header->nal_unit_type) {
    case VIDEO_PARAMETER_SET_NAL_UNIT_TYPE: {
        auto parameters = parse_video_parameter_set(nal_unit);
        if (!parameters.has_value())
            return Error::from_string_literal("Invalid H.265 video parameter set");
        return store(m_video, m_video_indices, parameters->vps_video_parameter_set_id, *parameters, nal_unit);
    }
    case SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE: {
        auto parameters = parse_sequence_parameter_set(nal_unit);
        if (!parameters.has_value())
            return Error::from_string_literal("Invalid H.265 sequence parameter set");
        return store(m_sequence, m_sequence_indices, parameters->sps_seq_parameter_set_id, *parameters, nal_unit);
    }
    case PICTURE_PARAMETER_SET_NAL_UNIT_TYPE: {
        auto parameters = parse_picture_parameter_set(nal_unit);
        if (!parameters.has_value())
            return Error::from_string_literal("Invalid H.265 picture parameter set");
        return store(m_picture, m_picture_indices, parameters->pps_pic_parameter_set_id, *parameters, nal_unit);
    }
    default:
        return false;
    }
}

// ISO/IEC 14496-15: HEVCDecoderConfigurationRecord, whose parameter sets are grouped into per-type arrays rather
// than the two counted runs an avcC carries.
Optional<H265::ParameterSets> H265::parse_parameter_sets_from_configuration_record(ReadonlyBytes record)
{
    // configurationVersion through numOfArrays.
    static constexpr size_t FIXED_HEADER_SIZE = 23;
    static constexpr size_t ARRAY_HEADER_SIZE = 3;
    static constexpr size_t LENGTH_SIZE_OFFSET = 21;
    static constexpr size_t ARRAY_COUNT_OFFSET = 22;

    if (record.size() < FIXED_HEADER_SIZE)
        return {};
    if (record[0] > 1) // configurationVersion
        return {};

    ParameterSets parameter_sets;
    parameter_sets.nal_unit_length_size = (record[LENGTH_SIZE_OFFSET] & 0x03) + 1;
    // ISO/IEC 14496-15 does not define a three-byte length prefix.
    if (parameter_sets.nal_unit_length_size == 3)
        return {};

    auto array_count = record[ARRAY_COUNT_OFFSET];
    auto remaining_data = record.slice(FIXED_HEADER_SIZE);

    for (u8 array_index = 0; array_index < array_count; array_index++) {
        if (remaining_data.size() < ARRAY_HEADER_SIZE)
            return parameter_sets;
        // The array states a NAL unit type of its own, but each unit's header is what the sets are keyed by.
        auto nal_unit_count = static_cast<u16>((remaining_data[1] << 8) | remaining_data[2]);
        remaining_data = remaining_data.slice(ARRAY_HEADER_SIZE);

        NALUnitIterator iterator { remaining_data, CONFIGURATION_RECORD_NAL_UNIT_LENGTH_SIZE };
        for (u16 index = 0; index < nal_unit_count; index++) {
            auto nal_unit = iterator.next();
            if (!nal_unit.has_value())
                return parameter_sets;

            auto header = parse_nal_unit_header(*nal_unit);
            if (!header.has_value())
                continue;
            if (header.value().nal_unit_type == PREFIX_SUPPLEMENTAL_ENHANCEMENT_INFORMATION_NAL_UNIT_TYPE) {
                parameter_sets.supplemental_enhancement_information.append(nal_unit.value());
                continue;
            }
            if (header.value().nuh_layer_id != 0) {
                if (header.value().nal_unit_type == SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE || header.value().nal_unit_type == PICTURE_PARAMETER_SET_NAL_UNIT_TYPE)
                    parameter_sets.enhancement_layer.append(nal_unit.value());
                continue;
            }
            switch (header->nal_unit_type) {
            case VIDEO_PARAMETER_SET_NAL_UNIT_TYPE:
                parameter_sets.video.append(*nal_unit);
                break;
            case SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE:
                parameter_sets.sequence.append(*nal_unit);
                break;
            case PICTURE_PARAMETER_SET_NAL_UNIT_TYPE:
                parameter_sets.picture.append(*nal_unit);
                break;
            default:
                break;
            }
        }
        remaining_data = iterator.remaining_data();
    }

    return parameter_sets;
}

// ISO/IEC 14496-15, 8.3.3.1.2: HEVCDecoderConfigurationRecord.
Optional<FixedArray<u8>> H265::configuration_record_from_parameter_sets(ParameterSetStore const& store)
{
    // Each array counts its parameter sets in 16 bits, and gives each a 16-bit length.
    auto fits = [](ByteBuffer const& nal_unit) { return nal_unit.size() <= NumericLimits<u16>::max(); };

    // A parameter set is only of use alongside the sets it refers to.
    Vector<ParameterSetStore::StoredSPS const*, 2> sequence_parameter_sets;
    for (auto const& set : store.sequence_parameter_sets()) {
        auto const* video_parameter_set = store.video_parameter_set(set.parameters.sps_video_parameter_set_id);
        if (fits(set.nal_unit) && video_parameter_set && fits(video_parameter_set->nal_unit))
            sequence_parameter_sets.append(&set);
    }
    Vector<ParameterSetStore::StoredVPS const*, 1> video_parameter_sets;
    for (auto const& set : store.video_parameter_sets()) {
        auto is_referenced = any_of(sequence_parameter_sets, [&](auto const* sequence_parameter_set) { return sequence_parameter_set->parameters.sps_video_parameter_set_id == set.parameters.vps_video_parameter_set_id; });
        if (is_referenced)
            video_parameter_sets.append(&set);
    }
    Vector<ParameterSetStore::StoredPPS const*, 2> picture_parameter_sets;
    for (auto const& set : store.picture_parameter_sets()) {
        auto is_referenced = any_of(sequence_parameter_sets, [&](auto const* sequence_parameter_set) { return sequence_parameter_set->parameters.sps_seq_parameter_set_id == set.parameters.pps_seq_parameter_set_id; });
        if (fits(set.nal_unit) && is_referenced)
            picture_parameter_sets.append(&set);
    }
    if (picture_parameter_sets.is_empty())
        return {};
    quick_sort(video_parameter_sets, [](auto const* a, auto const* b) { return a->parameters.vps_video_parameter_set_id < b->parameters.vps_video_parameter_set_id; });
    quick_sort(sequence_parameter_sets, [](auto const* a, auto const* b) { return a->parameters.sps_seq_parameter_set_id < b->parameters.sps_seq_parameter_set_id; });
    quick_sort(picture_parameter_sets, [](auto const* a, auto const* b) { return a->parameters.pps_pic_parameter_set_id < b->parameters.pps_pic_parameter_set_id; });

    // The record takes its format from the first SPS. Its general_profile_tier_level() is the 12 bytes after the
    // first byte of the SPS.
    auto const& first = *sequence_parameter_sets.first();
    if (first.parameters.bit_depth_luma > 15 || first.parameters.bit_depth_chroma > 15)
        return {};
    static constexpr size_t profile_tier_level_size = 12;
    Array<u8, profile_tier_level_size> profile_tier_level {};
    RBSPBitReader reader { first.nal_unit.span().slice(NAL_UNIT_HEADER_SIZE) };
    reader.skip_bits(8);
    for (auto& byte : profile_tier_level)
        byte = reader.read_bits<u8>(8);
    if (reader.has_overrun())
        return {};

    ByteBuffer record;
    record.append(1); // configurationVersion
    record.append(profile_tier_level.span());
    record.append(0xf0); // reserved, min_spatial_segmentation_idc
    record.append(0x00);
    record.append(0xfc);                                           // reserved, parallelismType
    record.append(0xfc | first.parameters.chroma_format_idc);      // reserved, chromaFormat
    record.append(0xf8 | (first.parameters.bit_depth_luma - 8));   // reserved, bitDepthLumaMinus8
    record.append(0xf8 | (first.parameters.bit_depth_chroma - 8)); // reserved, bitDepthChromaMinus8
    record.append(0x00);                                           // avgFrameRate
    record.append(0x00);
    // constantFrameRate, numTemporalLayers, temporalIdNested, and a lengthSizeMinusOne of 3.
    record.append(static_cast<u8>(((first.parameters.sps_max_sub_layers_minus1 + 1) << 3) | (first.parameters.sps_temporal_id_nesting_flag ? 0x04 : 0) | 3));
    record.append(3); // numOfArrays
    auto append_array = [&](u8 nal_unit_type, auto const& sets) {
        // array_completeness is 0, as the frames may carry parameter sets of their own.
        record.append(nal_unit_type);
        BigEndian<u16> count = static_cast<u16>(sets.size());
        record.append(&count, sizeof(count));
        for (auto const* set : sets) {
            BigEndian<u16> size = static_cast<u16>(set->nal_unit.size());
            record.append(&size, sizeof(size));
            record.append(set->nal_unit);
        }
    };
    append_array(VIDEO_PARAMETER_SET_NAL_UNIT_TYPE, video_parameter_sets);
    append_array(SEQUENCE_PARAMETER_SET_NAL_UNIT_TYPE, sequence_parameter_sets);
    append_array(PICTURE_PARAMETER_SET_NAL_UNIT_TYPE, picture_parameter_sets);
    return MUST(FixedArray<u8>::create(record.span()));
}

// general_profile_idc 1, Main.
static constexpr Array<u8, 111> MAIN_CONFIGURATION_RECORD {
    0x01, 0x01, 0x60, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xf8,
    0xf8, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x18, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60,
    0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00,
    0x01, 0x00, 0x2b, 0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x03, 0x00, 0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xcb, 0x96, 0x56, 0x54, 0xa4, 0xc2, 0xf0, 0x16, 0x80,
    0x80, 0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0,
    0x73, 0xc1, 0x89
};

// general_profile_idc 2, Main 10.
static constexpr Array<u8, 113> MAIN_10_CONFIGURATION_RECORD {
    0x01, 0x02, 0x20, 0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x18, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x02, 0x20,
    0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00,
    0x01, 0x00, 0x2d, 0x42, 0x01, 0x01, 0x02, 0x20, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x03, 0x00, 0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xca, 0xd9, 0x65, 0x65, 0x4a, 0x4c, 0x2f, 0x01, 0x68,
    0x08, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x40, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44,
    0x01, 0xc0, 0x73, 0xc1, 0x89
};

// general_profile_idc 4, Main 12.
static constexpr Array<u8, 110> MAIN_12_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x99, 0x88, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfd, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x99, 0x88, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2b, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x99, 0x88, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xa0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xca, 0x52, 0x96, 0x56, 0x54, 0xa4, 0xc2, 0xf0, 0x16, 0x80, 0x80,
    0x00, 0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0, 0x73,
    0xc1, 0x89
};

// general_profile_idc 4, Main 4:2:2 10.
static constexpr Array<u8, 111> MAIN_4_2_2_10_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfe, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9d, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xb0, 0x03, 0xc0, 0x80, 0x11, 0x07, 0xc4, 0xb6, 0x59, 0x59, 0x52, 0x93, 0x0b, 0xc0, 0x5a, 0x02, 0x00,
    0x00, 0x03, 0x00, 0x02, 0x00, 0x00, 0x03, 0x00, 0x32, 0x10, 0xa2, 0x00, 0x01, 0x00, 0x06, 0x44, 0x01, 0xc0,
    0x73, 0xc1, 0x89
};

// general_profile_idc 4, Main 4:2:2 12.
static constexpr Array<u8, 110> MAIN_4_2_2_12_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x99, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xfe, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x99, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2a, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x99, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0xb0, 0x03, 0xc0, 0x80, 0x10, 0xe4, 0x52, 0x96, 0x56, 0x69, 0x24, 0xca, 0xf0, 0x16, 0x80, 0x80, 0x00,
    0x00, 0x03, 0x00, 0x80, 0x00, 0x00, 0x0c, 0x84, 0xa2, 0x00, 0x01, 0x00, 0x07, 0x44, 0x01, 0xc1, 0x72, 0xb4,
    0x62, 0x40
};

// general_profile_idc 4, Main 4:4:4.
static constexpr Array<u8, 113> MAIN_4_4_4_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xf8,
    0xf8, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x94, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9e, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x20, 0xf8, 0x9c, 0xb2, 0xb2, 0xa5, 0x26, 0x17, 0x80, 0xb4, 0x04, 0x00,
    0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0x64, 0x20, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc0,
    0x73, 0x18, 0x30, 0x18, 0x90
};

// general_profile_idc 4, Main 4:4:4 10.
static constexpr Array<u8, 112> MAIN_4_4_4_10_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xfa,
    0xfa, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2b, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x9c, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x1c, 0x9b, 0x2c, 0xac, 0xd2, 0x49, 0x95, 0xe0, 0x2d, 0x01, 0x00, 0x00,
    0x03, 0x00, 0x01, 0x00, 0x00, 0x03, 0x00, 0x19, 0x08, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc1, 0x72,
    0x86, 0x0c, 0x46, 0x24
};

// general_profile_idc 4, Main 4:4:4 12.
static constexpr Array<u8, 113> MAIN_4_4_4_12_CONFIGURATION_RECORD {
    0x01, 0x04, 0x08, 0x00, 0x00, 0x00, 0x98, 0x08, 0x00, 0x00, 0x00, 0x00, 0x78, 0xf0, 0x00, 0xfc, 0xff, 0xfc,
    0xfc, 0x00, 0x00, 0x0f, 0x03, 0xa0, 0x00, 0x01, 0x00, 0x17, 0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08,
    0x00, 0x00, 0x03, 0x00, 0x98, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x78, 0x95, 0x98, 0x09, 0xa1, 0x00, 0x01,
    0x00, 0x2c, 0x42, 0x01, 0x01, 0x04, 0x08, 0x00, 0x00, 0x03, 0x00, 0x98, 0x08, 0x00, 0x00, 0x03, 0x00, 0x00,
    0x78, 0x90, 0x00, 0x78, 0x10, 0x02, 0x1c, 0x8a, 0x52, 0xca, 0xcd, 0x24, 0x99, 0x5e, 0x02, 0xd0, 0x10, 0x00,
    0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x01, 0x90, 0x80, 0xa2, 0x00, 0x01, 0x00, 0x08, 0x44, 0x01, 0xc1,
    0x72, 0x86, 0x0c, 0x46, 0x24
};

// ITU-T H.265 (07/2024), A.3.5: the range extensions profiles state the bit depth and chroma format they are
// limited to through the constraint flags that follow the four source flags.
// ITU-T H.265 (07/2024), 7.3.3: where each flag sits among the 48 constraint indicator bits, which open with the
// four source flags.
static constexpr size_t MAX_12BIT_CONSTRAINT_FLAG_INDEX = 4;
static constexpr size_t MAX_10BIT_CONSTRAINT_FLAG_INDEX = 5;
static constexpr size_t MAX_8BIT_CONSTRAINT_FLAG_INDEX = 6;
static constexpr size_t MAX_422CHROMA_CONSTRAINT_FLAG_INDEX = 7;
static constexpr size_t MAX_420CHROMA_CONSTRAINT_FLAG_INDEX = 8;
static constexpr size_t MAX_MONOCHROME_CONSTRAINT_FLAG_INDEX = 9;

static bool constraint_flag(Array<u8, 6> const& flags, size_t index)
{
    return (flags[index / 8] & (0x80 >> (index % 8))) != 0;
}

static void set_constraint_flag(Array<u8, 6>& flags, size_t index)
{
    flags[index / 8] |= 0x80 >> (index % 8);
}

static Optional<H265::Profile> range_extensions_profile(Array<u8, 6> const& constraint_indicator_flags)
{
    auto limited_to_12_bit = constraint_flag(constraint_indicator_flags, MAX_12BIT_CONSTRAINT_FLAG_INDEX);
    auto limited_to_10_bit = constraint_flag(constraint_indicator_flags, MAX_10BIT_CONSTRAINT_FLAG_INDEX);
    auto limited_to_8_bit = constraint_flag(constraint_indicator_flags, MAX_8BIT_CONSTRAINT_FLAG_INDEX);
    auto limited_to_4_2_2 = constraint_flag(constraint_indicator_flags, MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
    auto limited_to_4_2_0 = constraint_flag(constraint_indicator_flags, MAX_420CHROMA_CONSTRAINT_FLAG_INDEX);
    auto limited_to_monochrome = constraint_flag(constraint_indicator_flags, MAX_MONOCHROME_CONSTRAINT_FLAG_INDEX);

    if (!limited_to_12_bit)
        return {};
    u8 maximum_bit_depth = 12;
    if (limited_to_8_bit)
        maximum_bit_depth = 8;
    else if (limited_to_10_bit)
        maximum_bit_depth = 10;

    // A profile allowing more than a stream states still covers it, so the intra and still picture profiles resolve
    // to the profile whose bit depth and chroma format they constrain.
    if (limited_to_4_2_0) {
        if (maximum_bit_depth <= 8)
            return H265::Profile::Main;
        if (maximum_bit_depth <= 10)
            return H265::Profile::Main10;
        return H265::Profile::Main12;
    }
    if (limited_to_4_2_2) {
        if (maximum_bit_depth <= 10)
            return H265::Profile::Main422_10;
        return H265::Profile::Main422_12;
    }
    if (limited_to_monochrome)
        return {};
    if (maximum_bit_depth <= 8)
        return H265::Profile::Main444;
    if (maximum_bit_depth <= 10)
        return H265::Profile::Main444_10;
    return H265::Profile::Main444_12;
}

Optional<H265::Profile> H265::Parameters::profile() const
{
    // ITU-T H.265 (07/2024), A.3: profile_idc identifies a profile only within its own profile space.
    if (profile_space != 0)
        return {};

    // ITU-T H.265 (07/2024), A.3.2: general_profile_compatibility_flag[j] equal to 1 specifies that the stream
    // conforms to the profile that general_profile_idc equal to j indicates, whatever profile it names. These two
    // are the most constrained profiles a record was captured for, so a claim to either settles the answer.
    static constexpr u32 MAIN_COMPATIBILITY_FLAG = 1u << 1;
    static constexpr u32 MAIN_10_COMPATIBILITY_FLAG = 1u << 2;
    // ITU-T H.265 (07/2024), A.3.2: Main decoders also decode streams that conform to the Main Still Picture profile.
    static constexpr u32 MAIN_STILL_PICTURE_COMPATIBILITY_FLAG = 1u << 3;
    if ((profile_compatibility_flags & (MAIN_COMPATIBILITY_FLAG | MAIN_STILL_PICTURE_COMPATIBILITY_FLAG)) != 0)
        return Profile::Main;
    if ((profile_compatibility_flags & MAIN_10_COMPATIBILITY_FLAG) != 0)
        return Profile::Main10;

    switch (profile_idc) {
    case 1:
    case 3:
        return Profile::Main;
    case 2:
        return Profile::Main10;
    case 4:
        return range_extensions_profile(constraint_indicator_flags);
    default:
        return {};
    }
}

ReadonlyBytes H265::representative_configuration_record_for_profile(Profile profile)
{
    switch (profile) {
    case Profile::Main:
        return MAIN_CONFIGURATION_RECORD;
    case Profile::Main10:
        return MAIN_10_CONFIGURATION_RECORD;
    case Profile::Main12:
        return MAIN_12_CONFIGURATION_RECORD;
    case Profile::Main422_10:
        return MAIN_4_2_2_10_CONFIGURATION_RECORD;
    case Profile::Main422_12:
        return MAIN_4_2_2_12_CONFIGURATION_RECORD;
    case Profile::Main444:
        return MAIN_4_4_4_CONFIGURATION_RECORD;
    case Profile::Main444_10:
        return MAIN_4_4_4_10_CONFIGURATION_RECORD;
    case Profile::Main444_12:
        return MAIN_4_4_4_12_CONFIGURATION_RECORD;
    }
    VERIFY_NOT_REACHED();
}

H265::Parameters H265::canonical_parameters_for_profile(Profile profile)
{
    Parameters parameters {};
    // ITU-T H.265 (07/2024), 7.4.4: "When general_profile_space is equal to 0,
    // general_profile_compatibility_flag[ general_profile_idc ] shall be equal to 1."
    switch (profile) {
    case Profile::Main:
        parameters.profile_idc = 1;
        parameters.profile_compatibility_flags = 1u << 1;
        return parameters;
    case Profile::Main10:
        parameters.profile_idc = 2;
        parameters.profile_compatibility_flags = 1u << 2;
        return parameters;
    default:
        break;
    }

    // Only the flags the profile is read back from are set, so that the result resolves to it and states nothing
    // about the source or bit rate constraints a real stream would carry.
    auto set_flag = [&](size_t index) { set_constraint_flag(parameters.constraint_indicator_flags, index); };
    parameters.profile_idc = 4;
    parameters.profile_compatibility_flags = 1u << 4;
    set_flag(MAX_12BIT_CONSTRAINT_FLAG_INDEX);
    switch (profile) {
    case Profile::Main12:
        set_flag(MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
        set_flag(MAX_420CHROMA_CONSTRAINT_FLAG_INDEX);
        return parameters;
    case Profile::Main422_10:
        set_flag(MAX_10BIT_CONSTRAINT_FLAG_INDEX);
        set_flag(MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
        return parameters;
    case Profile::Main422_12:
        set_flag(MAX_422CHROMA_CONSTRAINT_FLAG_INDEX);
        return parameters;
    case Profile::Main444:
        set_flag(MAX_10BIT_CONSTRAINT_FLAG_INDEX);
        set_flag(MAX_8BIT_CONSTRAINT_FLAG_INDEX);
        return parameters;
    case Profile::Main444_10:
        set_flag(MAX_10BIT_CONSTRAINT_FLAG_INDEX);
        return parameters;
    case Profile::Main444_12:
        return parameters;
    default:
        VERIFY_NOT_REACHED();
    }
}

}

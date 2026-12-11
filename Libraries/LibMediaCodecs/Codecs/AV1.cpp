/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/GenericShorthands.h>
#include <LibMediaCodecs/BitReader.h>
#include <LibMediaCodecs/Codecs/AV1.h>
#include <LibMediaCodecs/Codecs/CodecString.h>
#include <LibMediaCodecs/Codecs/DolbyVision.h>
#include <LibMediaCodecs/Codecs/HDR10Plus.h>

namespace Media::Codecs {

static bool next_is_part_of_codec_parameters(GenericLexer const& lexer)
{
    return lexer.next_is('.')
        || lexer.next_is(is_ascii_digit)
        || lexer.next_is(is_any_of("avMH"sv));
}

static bool profile_and_color_config_is_valid(u8 profile, u8 bit_depth, Subsampling subsampling)
{
    switch (profile) {
    case 0:
        return first_is_one_of(bit_depth, 8, 10) && subsampling == Subsampling::yuv420();
    case 1:
        return first_is_one_of(bit_depth, 8, 10) && subsampling == Subsampling::yuv444();
    case 2:
        if (bit_depth == 12)
            return first_is_one_of(subsampling, Subsampling::yuv420(), Subsampling::yuv422(), Subsampling::yuv444());
        return first_is_one_of(bit_depth, 8, 10) && subsampling == Subsampling::yuv422();
    default:
        return false;
    }
}

static bool parameters_are_valid(AV1::Parameters const& parameters)
{
    if (parameters.level > 23 && parameters.level != 31)
        return false;
    if (parameters.tier == AV1::Tier::High && parameters.level < 8)
        return false;

    auto const& optional_fields = parameters.optional_fields;
    if (!profile_and_color_config_is_valid(parameters.profile, parameters.bit_depth, optional_fields.subsampling))
        return false;

    auto is_420 = optional_fields.subsampling == Subsampling::yuv420();
    if (optional_fields.chroma_sample_position != 0 && !is_420)
        return false;

    if (optional_fields.monochrome) {
        if (parameters.profile == 1)
            return false;
        if (!is_420)
            return false;
        if (optional_fields.chroma_sample_position != 0)
            return false;
    }

    if (optional_fields.cicp.matrix_coefficients() == MatrixCoefficients::Identity) {
        if (optional_fields.subsampling != Subsampling::yuv444())
            return false;
        if (optional_fields.cicp.video_full_range_flag() != VideoFullRangeFlag::Full)
            return false;
    }

    return true;
}

// https://aomediacodec.github.io/av1-isobmff/#codecsparam
Optional<AV1::Parameters> AV1::parse_codec_parameters(GenericLexer& lexer)
{
    if (!lexer.consume_specific('.'))
        return {};
    auto profile = consume_one_digit_decimal(lexer);
    if (!lexer.consume_specific('.'))
        return {};
    auto level = consume_two_digit_decimal(lexer);
    if (!profile.has_value() || !level.has_value() || lexer.is_eof())
        return {};

    Tier tier;
    if (lexer.consume_specific('M'))
        tier = Tier::Main;
    else if (lexer.consume_specific('H'))
        tier = Tier::High;
    else
        return {};

    if (!lexer.consume_specific('.'))
        return {};
    auto bit_depth = consume_two_digit_decimal(lexer);
    if (!bit_depth.has_value())
        return {};

    OptionalFields optional_fields;
    if (next_is_part_of_codec_parameters(lexer)) {
        if (!lexer.consume_specific('.'))
            return {};
        auto monochrome = consume_one_digit_decimal(lexer);
        if (!monochrome.has_value() || *monochrome > 1)
            return {};

        if (!lexer.consume_specific('.'))
            return {};
        auto chroma_subsampling_x = consume_one_digit_decimal(lexer);
        auto chroma_subsampling_y = consume_one_digit_decimal(lexer);
        auto chroma_sample_position = consume_one_digit_decimal(lexer);
        if (!chroma_subsampling_x.has_value() || !chroma_subsampling_y.has_value() || !chroma_sample_position.has_value())
            return {};
        if (*chroma_subsampling_x > 1 || *chroma_subsampling_y > 1)
            return {};
        if (*chroma_sample_position > 2)
            return {};

        if (!lexer.consume_specific('.'))
            return {};
        auto parsed_color_primaries = consume_two_digit_decimal(lexer);
        if (!lexer.consume_specific('.'))
            return {};
        auto parsed_transfer_characteristics = consume_two_digit_decimal(lexer);
        if (!lexer.consume_specific('.'))
            return {};
        auto parsed_matrix_coefficients = consume_two_digit_decimal(lexer);
        if (!parsed_color_primaries.has_value() || !parsed_transfer_characteristics.has_value() || !parsed_matrix_coefficients.has_value())
            return {};

        if (!lexer.consume_specific('.'))
            return {};
        auto video_full_range = consume_one_digit_decimal(lexer);
        if (!video_full_range.has_value() || *video_full_range > 1)
            return {};

        if (next_is_part_of_codec_parameters(lexer))
            return {};

        auto parsed_cicp = CodingIndependentCodePoints {
            color_primaries_from_code_point(*parsed_color_primaries),
            transfer_characteristics_from_code_point(*parsed_transfer_characteristics),
            matrix_coefficients_from_code_point(*parsed_matrix_coefficients),
            *video_full_range == 1 ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio,
        };
        if (!parsed_cicp.is_valid_or_unspecified())
            return {};

        optional_fields.monochrome = *monochrome == 1;
        optional_fields.subsampling = Subsampling { *chroma_subsampling_x == 1, *chroma_subsampling_y == 1 };
        optional_fields.chroma_sample_position = *chroma_sample_position;
        optional_fields.cicp = parsed_cicp;
    }

    Parameters parameters {
        *profile,
        *level,
        tier,
        *bit_depth,
        optional_fields,
    };
    if (!parameters_are_valid(parameters))
        return {};
    return parameters;
}

static constexpr u8 OBU_SEQUENCE_HEADER = 1;
static constexpr u8 OBU_METADATA = 5;
static constexpr u64 METADATA_TYPE_HDR_CLL = 1;
static constexpr u64 METADATA_TYPE_HDR_MDCV = 2;
static constexpr u64 METADATA_TYPE_ITUT_T35 = 4;
static constexpr u8 SELECT_SCREEN_CONTENT_TOOLS = 2;

static u8 bit_depth_from_configuration_record(u8 profile, bool high_bitdepth, bool twelve_bit)
{
    if (profile == 2 && high_bitdepth)
        return twelve_bit ? 12 : 10;
    return high_bitdepth ? 10 : 8;
}

// https://aomediacodec.github.io/av1-spec/#sequence-header-obu-syntax
static Optional<AV1::SequenceHeader> parse_sequence_header_obu(ReadonlyBytes obu)
{
    BitReader reader { obu };
    AV1::SequenceHeader sequence_header {};
    auto& parameters = sequence_header.parameters;
    auto& optional_fields = parameters.optional_fields;

    parameters.profile = reader.read_bits<u8>(3);
    reader.skip_bits(1); // still_picture
    auto reduced_still_picture_header = reader.read_bit();

    if (reduced_still_picture_header) {
        parameters.level = reader.read_bits<u8>(5);
    } else {
        auto decoder_model_info_present = false;
        u8 buffer_delay_length = 0;
        if (reader.read_bit()) {          // timing_info_present_flag
            reader.skip_bits(32);         // num_units_in_display_tick
            reader.skip_bits(32);         // time_scale
            if (reader.read_bit())        // equal_picture_interval
                reader.read_exp_golomb(); // num_ticks_per_picture_minus_1

            decoder_model_info_present = reader.read_bit();
            if (decoder_model_info_present) {
                buffer_delay_length = reader.read_bits<u8>(5) + 1;
                reader.skip_bits(32); // num_units_in_decoding_tick
                reader.skip_bits(5);  // buffer_removal_time_length_minus_1
                reader.skip_bits(5);  // frame_presentation_time_length_minus_1
            }
        }

        auto initial_display_delay_present = reader.read_bit();
        auto operating_point_count = reader.read_bits<u8>(5) + 1;
        for (int index = 0; index < operating_point_count; index++) {
            reader.skip_bits(12); // operating_point_idc
            auto level = reader.read_bits<u8>(5);
            auto tier = AV1::Tier::Main;
            if (level > 7 && reader.read_bit()) // seq_tier
                tier = AV1::Tier::High;

            if (index == 0) {
                parameters.level = level;
                parameters.tier = tier;
            }

            if (decoder_model_info_present && reader.read_bit()) { // decoder_model_present_for_this_op
                reader.skip_bits(buffer_delay_length);             // decoder_buffer_delay
                reader.skip_bits(buffer_delay_length);             // encoder_buffer_delay
                reader.skip_bits(1);                               // low_delay_mode_flag
            }
            if (initial_display_delay_present && reader.read_bit()) // initial_display_delay_present_for_this_op
                reader.skip_bits(4);                                // initial_display_delay_minus_1

            if (reader.has_overrun())
                return {};
        }
    }

    auto frame_width_bits = reader.read_bits<u8>(4) + 1;
    auto frame_height_bits = reader.read_bits<u8>(4) + 1;
    auto max_frame_width = reader.read_bits<u32>(frame_width_bits) + 1;
    auto max_frame_height = reader.read_bits<u32>(frame_height_bits) + 1;
    sequence_header.max_frame_size = { static_cast<int>(max_frame_width), static_cast<int>(max_frame_height) };

    if (!reduced_still_picture_header && reader.read_bit()) // frame_id_numbers_present_flag
        reader.skip_bits(4 + 3);                            // delta_frame_id_length_minus_2, additional_frame_id_length_minus_1

    reader.skip_bits(3); // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter

    if (!reduced_still_picture_header) {
        reader.skip_bits(4); // enable_interintra_compound through enable_dual_filter
        auto enable_order_hint = reader.read_bit();
        if (enable_order_hint)
            reader.skip_bits(2); // enable_jnt_comp, enable_ref_frame_mvs

        u8 force_screen_content_tools = SELECT_SCREEN_CONTENT_TOOLS;
        if (!reader.read_bit()) // seq_choose_screen_content_tools
            force_screen_content_tools = reader.read_bits<u8>(1);
        if (force_screen_content_tools > 0 && !reader.read_bit()) // seq_choose_integer_mv
            reader.skip_bits(1);                                  // seq_force_integer_mv

        if (enable_order_hint)
            reader.skip_bits(3); // order_hint_bits_minus_1
    }

    reader.skip_bits(3); // enable_superres, enable_cdef, enable_restoration

    // https://aomediacodec.github.io/av1-spec/#color-config-syntax
    auto high_bitdepth = reader.read_bit();
    auto twelve_bit = false;
    if (parameters.profile == 2 && high_bitdepth)
        twelve_bit = reader.read_bit();
    parameters.bit_depth = bit_depth_from_configuration_record(parameters.profile, high_bitdepth, twelve_bit);

    if (parameters.profile != 1)
        optional_fields.monochrome = reader.read_bit();

    auto color_primaries = ColorPrimaries::Unspecified;
    auto transfer_characteristics = TransferCharacteristics::Unspecified;
    auto matrix_coefficients = MatrixCoefficients::Unspecified;
    if (reader.read_bit()) { // color_description_present_flag
        color_primaries = color_primaries_from_code_point(reader.read_bits<u8>(8));
        transfer_characteristics = transfer_characteristics_from_code_point(reader.read_bits<u8>(8));
        matrix_coefficients = matrix_coefficients_from_code_point(reader.read_bits<u8>(8));
    }

    auto is_srgb = color_primaries == ColorPrimaries::BT709
        && transfer_characteristics == TransferCharacteristics::SRGB
        && matrix_coefficients == MatrixCoefficients::Identity;

    auto video_full_range_flag = VideoFullRangeFlag::Full;
    if (!is_srgb || optional_fields.monochrome)
        video_full_range_flag = reader.read_bit() ? VideoFullRangeFlag::Full : VideoFullRangeFlag::Studio;
    optional_fields.cicp = { color_primaries, transfer_characteristics, matrix_coefficients, video_full_range_flag };

    // Only 4:2:0 at twelve bits states its subsampling; every other combination is implied by the profile.
    optional_fields.subsampling = Subsampling::yuv420();
    if (!optional_fields.monochrome) {
        if (is_srgb || parameters.profile == 1) {
            optional_fields.subsampling = Subsampling { false, false };
        } else if (parameters.profile == 2 && parameters.bit_depth == 12) {
            auto subsampling_x = reader.read_bit();
            auto subsampling_y = subsampling_x && reader.read_bit();
            optional_fields.subsampling = Subsampling { subsampling_x, subsampling_y };
        } else if (parameters.profile == 2) {
            optional_fields.subsampling = Subsampling { true, false };
        }

        if (optional_fields.subsampling.x() && optional_fields.subsampling.y())
            optional_fields.chroma_sample_position = reader.read_bits<u8>(2);
    }

    if (reader.has_overrun())
        return {};
    if (!parameters_are_valid(parameters))
        return {};
    return sequence_header;
}

struct OBU {
    u8 type { 0 };
    ReadonlyBytes payload;
};

// https://aomediacodec.github.io/av1-spec/#obu-syntax
// Walks a series of OBUs, stopping at the first malformed one.
class OBUIterator {
public:
    explicit OBUIterator(ReadonlyBytes data)
        : m_remaining_data(data)
    {
    }

    Optional<OBU> next()
    {
        if (m_has_error || m_remaining_data.is_empty())
            return {};

        BitReader reader { m_remaining_data };
        if (reader.read_bit()) // obu_forbidden_bit
            return fail();
        auto obu_type = reader.read_bits<u8>(4);
        auto has_extension = reader.read_bit();
        auto has_size_field = reader.read_bit();
        reader.skip_bits(1); // obu_reserved_1bit
        if (has_extension)
            reader.skip_bits(8); // temporal_id, spatial_id and reserved bits

        auto payload_size = has_size_field ? reader.read_leb128() : 0;
        if (reader.has_overrun())
            return fail();

        auto header_size = reader.bit_position() / 8;
        auto payload = m_remaining_data.slice(header_size);
        if (has_size_field) {
            if (payload_size > payload.size())
                return fail();
            payload = payload.trim(payload_size);
        }

        m_remaining_data = m_remaining_data.slice(header_size + payload.size());
        return OBU { obu_type, payload };
    }

private:
    Optional<OBU> fail()
    {
        m_has_error = true;
        return {};
    }

    ReadonlyBytes m_remaining_data;
    bool m_has_error { false };
};

Optional<AV1::SequenceHeader> AV1::parse_sequence_header(ReadonlyBytes obus)
{
    OBUIterator iterator { obus };
    for (auto obu = iterator.next(); obu.has_value(); obu = iterator.next()) {
        if (obu->type == OBU_SEQUENCE_HEADER)
            return parse_sequence_header_obu(obu->payload);
    }
    return {};
}

// https://aomediacodec.github.io/av1-spec/#metadata-obu-syntax
// https://aomediacodec.github.io/av1-spec/#trailing-bits-syntax
// The metadata read here ends on a byte boundary, so its trailing one bit starts a byte of its own.
static Optional<ReadonlyBytes> without_byte_aligned_trailing_bits(ReadonlyBytes payload)
{
    constexpr u8 trailing_one_bit_byte = 0x80;
    for (size_t size = payload.size(); size > 0; size--) {
        if (payload[size - 1] == 0)
            continue;
        if (payload[size - 1] != trailing_one_bit_byte)
            return {};
        return payload.trim(size - 1);
    }
    return {};
}

static void read_high_dynamic_range_metadata_obu(ReadonlyBytes obu, ColorMetadata& metadata)
{
    auto payload = without_byte_aligned_trailing_bits(obu);
    if (!payload.has_value())
        return;
    BitReader reader { payload.value() };
    auto metadata_type = reader.read_leb128();
    if (metadata_type == METADATA_TYPE_HDR_CLL) {
        ContentLightLevelInformation information;
        information.maximum_content_light_level = reader.read_bits<u16>(16);
        information.maximum_frame_average_light_level = reader.read_bits<u16>(16);
        if (!reader.has_overrun())
            metadata.content_light_level_information = information;
    } else if (metadata_type == METADATA_TYPE_HDR_MDCV) {
        // The chromaticities are 0.16 fixed point, and the maximum and minimum luminances are 24.8 and 18.14.
        constexpr float chromaticity_units_per_unit = 65'536.0f;
        constexpr float maximum_luminance_units_per_candela_per_square_metre = 256.0f;
        constexpr float minimum_luminance_units_per_candela_per_square_metre = 16'384.0f;
        auto read_chromaticity = [&] {
            Chromaticity chromaticity;
            chromaticity.x = static_cast<float>(reader.read_bits<u16>(16)) / chromaticity_units_per_unit;
            chromaticity.y = static_cast<float>(reader.read_bits<u16>(16)) / chromaticity_units_per_unit;
            return chromaticity;
        };
        MasteringDisplayColorVolume volume;
        volume.red = read_chromaticity();
        volume.green = read_chromaticity();
        volume.blue = read_chromaticity();
        volume.white_point = read_chromaticity();
        volume.maximum_luminance = static_cast<float>(reader.read_bits<u32>(32)) / maximum_luminance_units_per_candela_per_square_metre;
        volume.minimum_luminance = static_cast<float>(reader.read_bits<u32>(32)) / minimum_luminance_units_per_candela_per_square_metre;
        if (!reader.has_overrun())
            metadata.mastering_display_color_volume = volume;
    } else if (metadata_type == METADATA_TYPE_ITUT_T35 && !reader.has_overrun()) {
        auto t35_message = payload->slice(reader.bit_position() / 8);
        auto luminance = hdr10_plus_maximum_scene_luminance(t35_message);
        if (!luminance.has_value())
            luminance = dolby_vision_maximum_scene_luminance_of_t35(t35_message);
        if (luminance.has_value())
            metadata.maximum_scene_luminance = luminance;
    }
}

ColorMetadata AV1::high_dynamic_range_metadata_of_obus(ReadonlyBytes obus)
{
    ColorMetadata metadata;
    OBUIterator iterator { obus };
    for (auto obu = iterator.next(); obu.has_value(); obu = iterator.next()) {
        if (obu->type == OBU_METADATA)
            read_high_dynamic_range_metadata_obu(obu->payload, metadata);
    }
    return metadata;
}

// https://aomediacodec.github.io/av1-isobmff/#av1codecconfigurationbox-syntax
Array<u8, 4> AV1::configuration_record(Parameters const& parameters)
{
    auto const& optional_fields = parameters.optional_fields;
    u8 tier = parameters.tier == Tier::High ? 1 : 0;
    u8 high_bitdepth = parameters.bit_depth > 8 ? 1 : 0;
    u8 twelve_bit = parameters.bit_depth == 12 ? 1 : 0;
    return Array<u8, 4> {
        0x81, // marker and version
        static_cast<u8>((parameters.profile << 5) | parameters.level),
        static_cast<u8>((tier << 7) | (high_bitdepth << 6) | (twelve_bit << 5) | (optional_fields.monochrome << 4)
            | (optional_fields.subsampling.x() << 3) | (optional_fields.subsampling.y() << 2) | optional_fields.chroma_sample_position),
        0, // initial_presentation_delay
    };
}

// https://aomediacodec.github.io/av1-isobmff/#av1codecconfigurationbox-syntax
Optional<AV1::Parameters> AV1::parse_configuration_record(ReadonlyBytes record)
{
    BitReader reader { record };
    if (!reader.read_bit()) // marker
        return {};
    if (reader.read_bits<u8>(7) != 1) // version
        return {};

    Parameters parameters {};
    parameters.profile = reader.read_bits<u8>(3);
    parameters.level = reader.read_bits<u8>(5);
    parameters.tier = reader.read_bit() ? Tier::High : Tier::Main;
    auto high_bitdepth = reader.read_bit();
    auto twelve_bit = reader.read_bit();

    auto& optional_fields = parameters.optional_fields;
    optional_fields.monochrome = reader.read_bit();
    auto chroma_subsampling_x = reader.read_bit();
    auto chroma_subsampling_y = reader.read_bit();
    optional_fields.subsampling = Subsampling { chroma_subsampling_x, chroma_subsampling_y };
    optional_fields.chroma_sample_position = reader.read_bits<u8>(2);
    reader.skip_bits(3); // Reserved
    reader.skip_bits(5); // initial_presentation_delay_present and the delay or reserved bits
    if (reader.has_overrun())
        return {};

    parameters.bit_depth = bit_depth_from_configuration_record(parameters.profile, high_bitdepth, twelve_bit);

    // The colour description is the only part of the sequence header that the record does not already carry.
    optional_fields.cicp = {};
    if (auto sequence_header = parse_sequence_header(record.slice(reader.bit_position() / 8)); sequence_header.has_value())
        optional_fields.cicp = sequence_header->parameters.optional_fields.cicp;

    if (!parameters_are_valid(parameters))
        return {};
    return parameters;
}

}

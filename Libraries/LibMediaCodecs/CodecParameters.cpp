/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/GenericLexer.h>
#include <AK/GenericShorthands.h>
#include <AK/StringBuilder.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/Codecs/MPEG4Audio.h>
#include <LibMediaCodecs/CodedFrame.h>

namespace Media {

static Optional<CodecID> parse_simple_codec_string(StringView string)
{
    if (first_is_one_of(string, "vp8"sv, "vp8.0"sv))
        return CodecID::VP8;
    if (first_is_one_of(string, "vp9"sv, "vp9.0"sv))
        return CodecID::VP9;
    if (string == "mp3"sv)
        return CodecID::MP3;
    if (string == "theora"sv)
        return CodecID::Theora;
    if (string == "vorbis"sv)
        return CodecID::Vorbis;
    if (first_is_one_of(string, "opus"sv, "Opus"sv))
        return CodecID::Opus;
    if (first_is_one_of(string, "flac"sv, "fLaC"sv))
        return CodecID::FLAC;
    if (string == "pcm-u8"sv)
        return CodecID::U8;
    if (string == "pcm-s16"sv)
        return CodecID::S16LE;
    if (string == "pcm-s24"sv)
        return CodecID::S24LE;
    if (string == "pcm-s32"sv)
        return CodecID::S32LE;
    if (string == "pcm-f32"sv)
        return CodecID::F32LE;
    if (string == "alaw"sv)
        return CodecID::ALaw;
    if (string == "ulaw"sv)
        return CodecID::MuLaw;
    return {};
}

Optional<ParsedCodec> parse_codec_parameters_string(StringView string)
{
    if (auto codec_id = parse_simple_codec_string(string); codec_id.has_value())
        return ParsedCodec { *codec_id };

    GenericLexer lexer { string };
    if (lexer.consume_specific("mp4a"sv)) {
        auto codec = Codecs::MPEG4Audio::parse_codec_parameters(lexer);
        if (!codec.has_value())
            return {};
        if (codec->has<Codecs::AAC::Parameters>())
            return ParsedCodec { codec->get<Codecs::AAC::Parameters>() };
        return ParsedCodec { CodecID::MP3 };
    }
    if (lexer.consume_specific("avc1"sv) || lexer.consume_specific("avc3"sv)) {
        if (lexer.is_eof())
            return ParsedCodec { CodecID::H264 };
        auto parameters = Codecs::H264::parse_codec_parameters(lexer);
        if (!parameters.has_value())
            return {};
        return ParsedCodec { *parameters };
    }
    if (lexer.consume_specific("hev1"sv) || lexer.consume_specific("hvc1"sv)) {
        auto parameters = Codecs::H265::parse_codec_parameters(lexer);
        if (!parameters.has_value())
            return {};
        return ParsedCodec { *parameters };
    }
    if (lexer.consume_specific("vp09"sv)) {
        auto parameters = Codecs::VP9::parse_codec_parameters(lexer);
        if (!parameters.has_value())
            return {};
        return ParsedCodec { *parameters };
    }
    if (lexer.consume_specific("av01"sv)) {
        auto parameters = Codecs::AV1::parse_codec_parameters(lexer);
        if (!parameters.has_value())
            return {};
        return ParsedCodec { *parameters };
    }

    return {};
}

static StringView simple_codec_string(CodecID codec_id)
{
    switch (codec_id) {
    case CodecID::VP8:
        return "vp8"sv;
    case CodecID::VP9:
        return "vp9"sv;
    case CodecID::AV1:
        return "av01"sv;
    case CodecID::H264:
        return "avc1"sv;
    case CodecID::H265:
        return "hvc1"sv;
    case CodecID::MP3:
        return "mp3"sv;
    case CodecID::AAC:
        return "mp4a"sv;
    case CodecID::Theora:
        return "theora"sv;
    case CodecID::Vorbis:
        return "vorbis"sv;
    case CodecID::Opus:
        return "opus"sv;
    case CodecID::FLAC:
        return "flac"sv;
    case CodecID::U8:
        return "pcm-u8"sv;
    case CodecID::S16LE:
        return "pcm-s16"sv;
    case CodecID::S24LE:
        return "pcm-s24"sv;
    case CodecID::S32LE:
        return "pcm-s32"sv;
    case CodecID::F32LE:
        return "pcm-f32"sv;
    case CodecID::ALaw:
        return "alaw"sv;
    case CodecID::MuLaw:
        return "ulaw"sv;
    default:
        return "unknown"sv;
    }
}

static u8 cicp_code(auto value) { return static_cast<u8>(to_underlying(value)); }

String codec_parameters_string(ParsedCodec const& codec)
{
    if (!codec.has_parameters())
        return MUST(String::from_utf8(simple_codec_string(codec.codec_id())));

    StringBuilder builder;
    switch (codec.codec_id()) {
    case CodecID::VP9: {
        auto const& parameters = codec.vp9_parameters().value();
        builder.appendff("vp09.{:02}.{:02}.{:02}", parameters.profile, parameters.level.value_or(0), parameters.bit_depth);
        // The color fields are left out together when they are all their defaults.
        auto const& color = parameters.color_parameters;
        if (color == Codecs::VP9::ColorParameters {})
            break;
        auto chroma_subsampling = Codecs::VP9::chroma_subsampling_of(color.subsampling);
        if (!chroma_subsampling.has_value())
            break;
        builder.appendff(".{:02}.{:02}.{:02}.{:02}.{:02}", to_underlying(chroma_subsampling.value()),
            cicp_code(color.cicp.color_primaries()), cicp_code(color.cicp.transfer_characteristics()), cicp_code(color.cicp.matrix_coefficients()),
            color.cicp.video_full_range_flag() == VideoFullRangeFlag::Full ? 1 : 0);
        break;
    }
    case CodecID::AV1: {
        auto const& parameters = codec.av1_parameters().value();
        builder.appendff("av01.{}.{:02}{}.{:02}", parameters.profile, parameters.level, parameters.tier == Codecs::AV1::Tier::High ? 'H' : 'M', parameters.bit_depth);
        // The optional fields are left out together when they are all their defaults.
        auto const& fields = parameters.optional_fields;
        if (fields == Codecs::AV1::OptionalFields {})
            break;
        builder.appendff(".{}.{}{}{}.{:02}.{:02}.{:02}.{}", fields.monochrome ? 1 : 0, fields.subsampling.x() ? 1 : 0, fields.subsampling.y() ? 1 : 0, fields.chroma_sample_position,
            cicp_code(fields.cicp.color_primaries()), cicp_code(fields.cicp.transfer_characteristics()), cicp_code(fields.cicp.matrix_coefficients()),
            fields.cicp.video_full_range_flag() == VideoFullRangeFlag::Full ? 1 : 0);
        break;
    }
    case CodecID::H264: {
        auto const& parameters = codec.h264_parameters().value();
        builder.appendff("avc1.{:02x}{:02x}{:02x}", parameters.profile_idc, parameters.constraint_set_flags, parameters.level_idc);
        break;
    }
    case CodecID::H265: {
        auto const& parameters = codec.h265_parameters().value();
        builder.append("hvc1."sv);
        if (parameters.profile_space != 0)
            builder.append(static_cast<char>('A' + parameters.profile_space - 1));
        builder.appendff("{}.{:X}.{}{}", parameters.profile_idc, parameters.profile_compatibility_flags, parameters.tier_flag ? 'H' : 'L', parameters.level_idc);
        // Trailing bytes of zero are left out.
        auto const& flags = parameters.constraint_indicator_flags;
        auto flag_count = flags.size();
        while (flag_count > 0 && flags[flag_count - 1] == 0)
            flag_count--;
        for (size_t index = 0; index < flag_count; index++)
            builder.appendff(".{:X}", flags[index]);
        break;
    }
    case CodecID::AAC: {
        auto const& parameters = codec.aac_parameters().value();
        builder.appendff("mp4a.{:02x}", parameters.object_type_indication);
        if (parameters.audio_object_type.has_value())
            builder.appendff(".{}", *parameters.audio_object_type);
        break;
    }
    default:
        builder.append(simple_codec_string(codec.codec_id()));
        break;
    }
    return builder.to_string_without_validation();
}

Optional<ParsedCodec> parse_configuration_record(CodecID codec_id, ReadonlyBytes configuration_record)
{
    if (configuration_record.is_empty())
        return {};

    switch (codec_id) {
    case CodecID::AV1:
        if (auto parameters = Codecs::AV1::parse_configuration_record(configuration_record); parameters.has_value())
            return ParsedCodec { *parameters };
        return {};
    case CodecID::H264:
        if (auto parameters = Codecs::H264::parse_configuration_record(configuration_record); parameters.has_value())
            return ParsedCodec { *parameters };
        return {};
    case CodecID::H265:
        if (auto parameters = Codecs::H265::parse_configuration_record(configuration_record); parameters.has_value())
            return ParsedCodec { *parameters };
        return {};
    case CodecID::VP9:
        if (auto parameters = Codecs::VP9::parse_configuration_record(configuration_record); parameters.has_value())
            return ParsedCodec { *parameters };
        return {};
    default:
        return {};
    }
}

static Optional<ParsedCodec> parse_codec_config_from_frame_data(CodecID codec_id, ReadonlyBytes coded_data)
{
    switch (codec_id) {
    case CodecID::VP9: {
        auto header = Codecs::VP9::parse_frame_header(coded_data);
        if (!header.has_value())
            return {};
        return ParsedCodec { header->parameters() };
    }
    default:
        return {};
    }
}

void ParsedCodec::adopt_specified_values(ParsedCodec const& other)
{
    if (other.m_codec_id != m_codec_id || !m_parameters.has_value()) {
        *this = other;
        return;
    }
    if (!other.m_parameters.has_value())
        return;

    auto drop_identity_matrix_of_subsampled_layout = [](CodingIndependentCodePoints& cicp, Subsampling subsampling) {
        if (cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling != Subsampling::yuv444())
            cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
    };

    switch (m_codec_id) {
    case CodecID::VP9: {
        auto& parameters = m_parameters->vp9;
        auto const& other_parameters = other.m_parameters->vp9;
        parameters.profile = other_parameters.profile;
        if (other_parameters.level.has_value())
            parameters.level = other_parameters.level;
        parameters.bit_depth = other_parameters.bit_depth;
        parameters.color_parameters.subsampling = other_parameters.color_parameters.subsampling;
        parameters.color_parameters.cicp.adopt_specified_values(other_parameters.color_parameters.cicp);
        drop_identity_matrix_of_subsampled_layout(parameters.color_parameters.cicp, parameters.color_parameters.subsampling);
        return;
    }
    case CodecID::AV1: {
        auto& parameters = m_parameters->av1;
        auto const& other_parameters = other.m_parameters->av1;
        auto cicp = parameters.optional_fields.cicp;
        cicp.adopt_specified_values(other_parameters.optional_fields.cicp);
        parameters = other_parameters;
        drop_identity_matrix_of_subsampled_layout(cicp, parameters.optional_fields.subsampling);
        if (cicp.matrix_coefficients() == MatrixCoefficients::Identity && cicp.video_full_range_flag() != VideoFullRangeFlag::Full)
            cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
        parameters.optional_fields.cicp = cicp;
        return;
    }
    default:
        *this = other;
        return;
    }
}

ParsedCodec parsed_codec_for_coded_frame(CodedFrame const& coded_frame, ParsedCodec const& container_codec)
{
    auto codec_id = coded_frame.codec_id();

    if (auto frame_config = coded_frame.new_codec_configuration(); frame_config.has_value()) {
        if (auto parsed_frame_config = parse_configuration_record(codec_id, *frame_config); parsed_frame_config.has_value())
            return parsed_frame_config.release_value();
    }

    if (container_codec.codec_id() == codec_id && container_codec.has_parameters())
        return container_codec;

    if (auto parsed_bitstream_config = parse_codec_config_from_frame_data(codec_id, coded_frame.data()); parsed_bitstream_config.has_value())
        return parsed_bitstream_config.release_value();

    return ParsedCodec { codec_id };
}

ParsedCodec normalize_parsed_codec_for_support_keying(ParsedCodec const& codec)
{
    switch (codec.codec_id()) {
    case CodecID::VP9: {
        auto parameters = codec.vp9_parameters().value_or({ .profile = 0, .level = {}, .bit_depth = 8, .color_parameters = {} });
        parameters.level = {};
        parameters.color_parameters.cicp = {};
        return ParsedCodec { parameters };
    }
    case CodecID::AV1: {
        auto parameters = codec.av1_parameters().value_or({ .profile = 0, .level = 0, .tier = Codecs::AV1::Tier::Main, .bit_depth = 8, .optional_fields = {} });
        parameters.level = 0;
        parameters.tier = Codecs::AV1::Tier::Main;
        parameters.optional_fields.cicp = {};
        return ParsedCodec { parameters };
    }
    case CodecID::H264: {
        Optional<Codecs::H264::Profile> profile = Codecs::H264::Profile::Main;
        if (auto parameters = codec.h264_parameters(); parameters.has_value())
            profile = parameters->profile();
        // Decoders can only support profiles that we recognize, so the rest share one key.
        if (!profile.has_value())
            return ParsedCodec { Codecs::H264::Parameters {} };
        return ParsedCodec { Codecs::H264::canonical_parameters_for_profile(*profile) };
    }
    case CodecID::H265: {
        Optional<Codecs::H265::Profile> profile = Codecs::H265::Profile::Main;
        if (auto parameters = codec.h265_parameters(); parameters.has_value())
            profile = parameters->profile();
        if (!profile.has_value())
            return ParsedCodec { Codecs::H265::Parameters {} };
        return ParsedCodec { Codecs::H265::canonical_parameters_for_profile(*profile) };
    }
    default:
        return codec;
    }
}

}

namespace IPC {

template<>
ErrorOr<void> encode(Encoder& encoder, Media::ParsedCodec const& codec)
{
    TRY(encoder.encode(codec.codec_id()));
    TRY(encoder.encode(codec.has_parameters()));
    if (!codec.has_parameters())
        return {};

    switch (codec.codec_id()) {
    case Media::CodecID::AAC: {
        auto const& parameters = *codec.aac_parameters();
        TRY(encoder.encode(parameters.object_type_indication));
        TRY(encoder.encode(parameters.audio_object_type));
        return {};
    }
    case Media::CodecID::H264: {
        auto const& parameters = *codec.h264_parameters();
        TRY(encoder.encode(parameters.profile_idc));
        TRY(encoder.encode(parameters.constraint_set_flags));
        TRY(encoder.encode(parameters.level_idc));
        return {};
    }
    case Media::CodecID::H265: {
        auto const& parameters = *codec.h265_parameters();
        for (auto flags : parameters.constraint_indicator_flags)
            TRY(encoder.encode(flags));
        TRY(encoder.encode(parameters.profile_compatibility_flags));
        TRY(encoder.encode(parameters.profile_space));
        TRY(encoder.encode(parameters.profile_idc));
        TRY(encoder.encode(parameters.level_idc));
        TRY(encoder.encode(parameters.tier_flag));
        return {};
    }
    case Media::CodecID::AV1: {
        auto const& parameters = *codec.av1_parameters();
        TRY(encoder.encode(parameters.profile));
        TRY(encoder.encode(parameters.level));
        TRY(encoder.encode(parameters.tier));
        TRY(encoder.encode(parameters.bit_depth));
        TRY(encoder.encode(parameters.optional_fields.monochrome));
        TRY(encoder.encode(parameters.optional_fields.subsampling.x()));
        TRY(encoder.encode(parameters.optional_fields.subsampling.y()));
        TRY(encoder.encode(parameters.optional_fields.chroma_sample_position));
        TRY(encoder.encode(parameters.optional_fields.cicp));
        return {};
    }
    case Media::CodecID::VP9: {
        auto const& parameters = *codec.vp9_parameters();
        TRY(encoder.encode(parameters.profile));
        TRY(encoder.encode(parameters.level));
        TRY(encoder.encode(parameters.bit_depth));
        TRY(encoder.encode(parameters.color_parameters.subsampling.x()));
        TRY(encoder.encode(parameters.color_parameters.subsampling.y()));
        TRY(encoder.encode(parameters.color_parameters.cicp));
        return {};
    }
    default:
        VERIFY_NOT_REACHED();
    }
}

template<>
ErrorOr<Media::ParsedCodec> decode(Decoder& decoder)
{
    auto codec_id = TRY(decoder.decode<Media::CodecID>());
    if (!TRY(decoder.decode<bool>()))
        return Media::ParsedCodec { codec_id };

    switch (codec_id) {
    case Media::CodecID::AAC: {
        Media::Codecs::AAC::Parameters parameters {};
        parameters.object_type_indication = TRY(decoder.decode<u8>());
        parameters.audio_object_type = TRY(decoder.decode<Optional<u32>>());
        return Media::ParsedCodec { parameters };
    }
    case Media::CodecID::H264: {
        Media::Codecs::H264::Parameters parameters;
        parameters.profile_idc = TRY(decoder.decode<u8>());
        parameters.constraint_set_flags = TRY(decoder.decode<u8>());
        parameters.level_idc = TRY(decoder.decode<u8>());
        return Media::ParsedCodec { parameters };
    }
    case Media::CodecID::H265: {
        Media::Codecs::H265::Parameters parameters;
        for (auto& flags : parameters.constraint_indicator_flags)
            flags = TRY(decoder.decode<u8>());
        parameters.profile_compatibility_flags = TRY(decoder.decode<u32>());
        parameters.profile_space = TRY(decoder.decode<u8>());
        if (parameters.profile_space > 3)
            return Error::from_string_literal("Invalid H.265 profile space");
        parameters.profile_idc = TRY(decoder.decode<u8>());
        parameters.level_idc = TRY(decoder.decode<u8>());
        parameters.tier_flag = TRY(decoder.decode<bool>());
        return Media::ParsedCodec { parameters };
    }
    case Media::CodecID::AV1: {
        Media::Codecs::AV1::Parameters parameters;
        parameters.profile = TRY(decoder.decode<u8>());
        parameters.level = TRY(decoder.decode<u8>());
        parameters.tier = TRY(decoder.decode<Media::Codecs::AV1::Tier>());
        parameters.bit_depth = TRY(decoder.decode<u8>());
        parameters.optional_fields.monochrome = TRY(decoder.decode<bool>());
        auto subsampling_x = TRY(decoder.decode<bool>());
        auto subsampling_y = TRY(decoder.decode<bool>());
        parameters.optional_fields.subsampling = { subsampling_x, subsampling_y };
        parameters.optional_fields.chroma_sample_position = TRY(decoder.decode<u8>());
        parameters.optional_fields.cicp = TRY(decoder.decode<Media::CodingIndependentCodePoints>());
        return Media::ParsedCodec { parameters };
    }
    case Media::CodecID::VP9: {
        Media::Codecs::VP9::Parameters parameters;
        parameters.profile = TRY(decoder.decode<u8>());
        parameters.level = TRY(decoder.decode<Optional<u8>>());
        parameters.bit_depth = TRY(decoder.decode<u8>());
        auto subsampling_x = TRY(decoder.decode<bool>());
        auto subsampling_y = TRY(decoder.decode<bool>());
        parameters.color_parameters.subsampling = { subsampling_x, subsampling_y };
        parameters.color_parameters.cicp = TRY(decoder.decode<Media::CodingIndependentCodePoints>());
        return Media::ParsedCodec { parameters };
    }
    default:
        return Error::from_string_literal("Codec parameters for a codec that has none");
    }
}

}

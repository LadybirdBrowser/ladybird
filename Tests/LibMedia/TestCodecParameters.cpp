/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/FixedArray.h>
#include <LibCore/File.h>
#include <LibMedia/Demuxer.h>
#include <LibMedia/DemuxerRegistry.h>
#include <LibMedia/IncrementallyPopulatedStream.h>
#include <LibMediaCodecs/CodecParameters.h>
#include <LibMediaCodecs/Codecs/NALUnit.h>
#include <LibMediaCodecs/Codecs/StreamFormatTracker.h>
#include <LibMediaCodecs/CodedFrame.h>
#include <LibTest/TestCase.h>

namespace {

Media::CodedFrame vp9_coded_frame(ReadonlyBytes data, Optional<ReadonlyBytes> configuration_record = {})
{
    auto copy_of = [](ReadonlyBytes bytes) {
        auto storage = MUST(FixedArray<u8>::create(bytes.size()));
        bytes.copy_to(storage.span());
        return storage;
    };
    Optional<FixedArray<u8>> configuration;
    if (configuration_record.has_value())
        configuration = copy_of(*configuration_record);
    return Media::CodedFrame { Media::CodecID::VP9, {}, {}, {}, Media::FrameFlags::Keyframe, copy_of(data), move(configuration) };
}

}

TEST_CASE(simple_codec_strings)
{
    struct TestCase {
        StringView codec_string;
        Media::CodecID codec_id;
    };
    for (auto test_case : {
             TestCase { "vp8"sv, Media::CodecID::VP8 },
             TestCase { "vp8.0"sv, Media::CodecID::VP8 },
             TestCase { "mp3"sv, Media::CodecID::MP3 },
             TestCase { "theora"sv, Media::CodecID::Theora },
             TestCase { "vorbis"sv, Media::CodecID::Vorbis },
             TestCase { "opus"sv, Media::CodecID::Opus },
             TestCase { "Opus"sv, Media::CodecID::Opus },
             TestCase { "flac"sv, Media::CodecID::FLAC },
             TestCase { "fLaC"sv, Media::CodecID::FLAC },
             TestCase { "pcm-u8"sv, Media::CodecID::U8 },
             TestCase { "pcm-s16"sv, Media::CodecID::S16LE },
             TestCase { "pcm-s24"sv, Media::CodecID::S24LE },
             TestCase { "pcm-s32"sv, Media::CodecID::S32LE },
             TestCase { "pcm-f32"sv, Media::CodecID::F32LE },
             TestCase { "alaw"sv, Media::CodecID::ALaw },
             TestCase { "ulaw"sv, Media::CodecID::MuLaw },
         }) {
        auto codec = Media::parse_codec_parameters_string(test_case.codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), test_case.codec_id);
        EXPECT(!codec->has_parameters());
    }
}

TEST_CASE(vp9_legacy_codec_string)
{
    for (auto codec_string : { "vp9"sv, "vp9.0"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), Media::CodecID::VP9);
        EXPECT(!codec->has_parameters());
    }
}

TEST_CASE(vp9_codec_parameters)
{
    auto codec = Media::parse_codec_parameters_string("vp09.02.10.10.01.09.16.09.01"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->codec_id(), Media::CodecID::VP9);
    EXPECT(codec->has_parameters());

    auto const& parameters = codec->vp9_parameters().value();
    EXPECT_EQ(parameters.profile, 2);
    EXPECT_EQ(parameters.level, 10);
    EXPECT_EQ(parameters.bit_depth, 10);
    EXPECT(parameters.color_parameters.subsampling == Media::Subsampling::yuv420());
    EXPECT_EQ(parameters.color_parameters.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(parameters.color_parameters.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);
    EXPECT_EQ(parameters.color_parameters.cicp.matrix_coefficients(), Media::MatrixCoefficients::BT2020NonConstantLuminance);
    EXPECT_EQ(parameters.color_parameters.cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Full);

    codec = Media::parse_codec_parameters_string("vp09.00.41.08"sv);
    EXPECT(codec.has_value());
    EXPECT(codec->vp9_parameters()->color_parameters.subsampling == Media::Subsampling::yuv420());
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.color_primaries(), Media::ColorPrimaries::BT709);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.transfer_characteristics(), Media::TransferCharacteristics::BT709);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.matrix_coefficients(), Media::MatrixCoefficients::BT709);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Studio);

    // A string may state Unspecified, which is preserved rather than resolved to the omitted-field defaults.
    codec = Media::parse_codec_parameters_string("vp09.00.41.08.01.02.02.02.00"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.color_primaries(), Media::ColorPrimaries::Unspecified);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.transfer_characteristics(), Media::TransferCharacteristics::Unspecified);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.matrix_coefficients(), Media::MatrixCoefficients::Unspecified);

    codec = Media::parse_codec_parameters_string("vp09.01.41.08.03.22.18.14.00"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.color_primaries(), Media::ColorPrimaries::EBU3213);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.transfer_characteristics(), Media::TransferCharacteristics::HLG);
    EXPECT_EQ(codec->vp9_parameters()->color_parameters.cicp.matrix_coefficients(), Media::MatrixCoefficients::ICtCp);
}

TEST_CASE(invalid_vp9_codec_parameters)
{
    EXPECT(!Media::parse_codec_parameters_string("vp09"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.01"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.04.41.08"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.42.08"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.09"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.04.01.01.01.00"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.01.03.01.01.00"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.01.01.03.01.00"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.01.01.01.03.00"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("vp09.00.41.08.01.01.01.01.02"sv).has_value());
}

TEST_CASE(av1_codec_parameters)
{
    auto codec = Media::parse_codec_parameters_string("av01.0.05M.08"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->codec_id(), Media::CodecID::AV1);
    EXPECT(codec->has_parameters());

    auto const& parameters = codec->av1_parameters().value();
    EXPECT_EQ(parameters.profile, 0);
    EXPECT_EQ(parameters.level, 5);
    EXPECT(parameters.tier == Media::Codecs::AV1::Tier::Main);
    EXPECT_EQ(parameters.bit_depth, 8);

    // Omitting the optional fields assumes the values that the codecs parameter table lists.
    EXPECT(!parameters.optional_fields.monochrome);
    EXPECT(parameters.optional_fields.subsampling == Media::Subsampling::yuv420());
    EXPECT_EQ(parameters.optional_fields.chroma_sample_position, 0);
    EXPECT_EQ(parameters.optional_fields.cicp.color_primaries(), Media::ColorPrimaries::BT709);
    EXPECT_EQ(parameters.optional_fields.cicp.transfer_characteristics(), Media::TransferCharacteristics::BT709);
    EXPECT_EQ(parameters.optional_fields.cicp.matrix_coefficients(), Media::MatrixCoefficients::BT709);
    EXPECT_EQ(parameters.optional_fields.cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Studio);

    codec = Media::parse_codec_parameters_string("av01.0.08M.10.0.110.09.16.09.0"sv);
    EXPECT(codec.has_value());
    auto const& optional_fields = codec->av1_parameters()->optional_fields;
    EXPECT(!optional_fields.monochrome);
    EXPECT(optional_fields.subsampling == Media::Subsampling::yuv420());
    EXPECT_EQ(optional_fields.chroma_sample_position, 0);
    EXPECT_EQ(optional_fields.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(optional_fields.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);
    EXPECT_EQ(optional_fields.cicp.matrix_coefficients(), Media::MatrixCoefficients::BT2020NonConstantLuminance);
    EXPECT_EQ(optional_fields.cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Studio);

    // A string may state Unspecified, which is preserved rather than resolved to the omitted-field defaults.
    codec = Media::parse_codec_parameters_string("av01.0.05M.08.0.110.02.02.02.0"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->av1_parameters()->optional_fields.cicp.color_primaries(), Media::ColorPrimaries::Unspecified);
    EXPECT_EQ(codec->av1_parameters()->optional_fields.cicp.transfer_characteristics(), Media::TransferCharacteristics::Unspecified);
    EXPECT_EQ(codec->av1_parameters()->optional_fields.cicp.matrix_coefficients(), Media::MatrixCoefficients::Unspecified);

    EXPECT(Media::parse_codec_parameters_string("av01.0.05M.08garbage"sv).has_value());
    EXPECT(Media::parse_codec_parameters_string("av01.0.08M.10.0.110.09.16.09.0garbage"sv).has_value());
}

TEST_CASE(invalid_av1_codec_parameters)
{
    EXPECT(!Media::parse_codec_parameters_string("av01"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.080"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08.garbage"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08a"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08v"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08M"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08H"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.08.0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.3.05M.08"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.2.08M.12.0.010.01.01.01.0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.24M.08"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05H.08"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.05M.12"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("av01.0.08M.10.0.110.03.01.01.0"sv).has_value());
}

TEST_CASE(h264_codec_parameters)
{
    for (auto codec_string : { "avc1"sv, "avc3"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), Media::CodecID::H264);
        EXPECT(!codec->has_parameters());
    }

    for (auto codec_string : { "avc1.4D401E"sv, "avc1.4d401e"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), Media::CodecID::H264);
        EXPECT(codec->has_parameters());
        EXPECT_EQ(codec->h264_parameters()->profile_idc, 0x4d);
        EXPECT_EQ(codec->h264_parameters()->constraint_set_flags, 0x40);
        EXPECT_EQ(codec->h264_parameters()->level_idc, 0x1e);
    }
}

TEST_CASE(invalid_h264_codec_parameters)
{
    EXPECT(!Media::parse_codec_parameters_string("avc1."sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("avc1.64002"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("avc1.640028.1"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("avc1.64002g"sv).has_value());
}

TEST_CASE(h265_codec_parameters)
{
    for (auto codec_string : { "hvc1.1.6.L93.B0"sv, "hev1.1.6.L93.B0"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), Media::CodecID::H265);
        EXPECT(codec->has_parameters());

        auto const& parameters = codec->h265_parameters().value();
        EXPECT_EQ(parameters.profile_space, 0);
        EXPECT_EQ(parameters.profile_idc, 1);
        EXPECT_EQ(parameters.profile_compatibility_flags, 0x6u);
        EXPECT(!parameters.tier_flag);
        EXPECT_EQ(parameters.level_idc, 93);
        EXPECT_EQ(parameters.constraint_indicator_flags, (Array<u8, 6> { 0xb0, 0, 0, 0, 0, 0 }));
    }

    auto codec = Media::parse_codec_parameters_string("hvc1.A12.80000000.H255.90.12.34.56.78.9a"sv);
    EXPECT(codec.has_value());
    auto const& parameters = codec->h265_parameters().value();
    EXPECT_EQ(parameters.profile_space, 1);
    EXPECT_EQ(parameters.profile_idc, 12);
    EXPECT_EQ(parameters.profile_compatibility_flags, 0x80000000u);
    EXPECT(parameters.tier_flag);
    EXPECT_EQ(parameters.level_idc, 255);
    EXPECT_EQ(parameters.constraint_indicator_flags, (Array<u8, 6> { 0x90, 0x12, 0x34, 0x56, 0x78, 0x9a }));

    codec = Media::parse_codec_parameters_string("hvc1.2.4.L153"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->h265_parameters()->constraint_indicator_flags, (Array<u8, 6> {}));

    codec = Media::parse_codec_parameters_string("hvc1.1.40000000.L60.80.0.0.0.0.0"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->h265_parameters()->profile_idc, 1);
    EXPECT_EQ(codec->h265_parameters()->profile_compatibility_flags, 0x40000000u);
    EXPECT_EQ(codec->h265_parameters()->level_idc, 60);
    EXPECT_EQ(codec->h265_parameters()->constraint_indicator_flags, (Array<u8, 6> { 0x80, 0, 0, 0, 0, 0 }));
}

TEST_CASE(invalid_h265_codec_parameters)
{
    EXPECT(!Media::parse_codec_parameters_string("hvc1"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.32.6.L93.B0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.123456789.L93.B0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.6.M93.B0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.6.L256.B0"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.6.L93.B0.00.00.00.00.00.00"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.6.L93.100"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("hvc1.1.6.L93.B0garbage"sv).has_value());
}

TEST_CASE(mpeg_4_audio_codec_parameters)
{
    auto codec = Media::parse_codec_parameters_string("mp4a.40"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->codec_id(), Media::CodecID::AAC);
    EXPECT(codec->has_parameters());
    EXPECT_EQ(codec->aac_parameters()->object_type_indication, 0x40);
    EXPECT(!codec->aac_parameters()->audio_object_type.has_value());

    codec = Media::parse_codec_parameters_string("mp4a.40.02"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->aac_parameters()->audio_object_type, 2u);

    codec = Media::parse_codec_parameters_string("mp4a.67"sv);
    EXPECT(codec.has_value());
    EXPECT_EQ(codec->codec_id(), Media::CodecID::AAC);
    EXPECT_EQ(codec->aac_parameters()->object_type_indication, 0x67);

    for (auto codec_string : { "mp4a.69"sv, "mp4a.6B"sv, "mp4a.6b"sv }) {
        codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT_EQ(codec->codec_id(), Media::CodecID::MP3);
        EXPECT(!codec->has_parameters());
    }
}

TEST_CASE(invalid_mpeg_4_audio_codec_parameters)
{
    EXPECT(!Media::parse_codec_parameters_string("mp4a"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("mp4a.4"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("mp4a.400"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("mp4a.40."sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("mp4a.40.2.1"sv).has_value());
    EXPECT(!Media::parse_codec_parameters_string("mp4a.67.2"sv).has_value());
}

TEST_CASE(fully_specified_codec_parameters)
{
    for (auto codec_string : { "mp4a.40"sv, "avc1"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT(!codec->is_fully_specified());
    }

    for (auto codec_string : { "mp4a.40.2"sv, "mp4a.67"sv, "av01.0.05M.08"sv, "avc1.4d401e"sv, "hvc1.1.6.L93.B0"sv, "vp9"sv, "vp09.00.41.08"sv, "opus"sv }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        EXPECT(codec.has_value());
        EXPECT(codec->is_fully_specified());
    }
}

TEST_CASE(unrecognized_profiles_share_one_support_key)
{
    auto support_key_for = [](StringView codec_string) {
        return Media::normalize_parsed_codec_for_support_keying(Media::parse_codec_parameters_string(codec_string).value());
    };

    struct SupportKeyCase {
        StringView unrecognized_profile;
        StringView other_unrecognized_profile;
        StringView recognized_profile;
    };
    Array<SupportKeyCase, 2> const cases { {
        { "avc1.860028"sv, "avc1.8b0033"sv, "avc1.42001e"sv },
        { "hev1.31.00000000.L120.00.00.00.00"sv, "hvc1.9.200.H153.90.12"sv, "hvc1.1.6.L93.B0"sv },
    } };
    for (auto const& support_key_case : cases) {
        auto key = support_key_for(support_key_case.unrecognized_profile);
        EXPECT(key == support_key_for(support_key_case.other_unrecognized_profile));
        EXPECT(key != support_key_for(support_key_case.recognized_profile));
        // The shared key has to stay unrecognized, or it would be answered for a real profile.
        EXPECT(key == Media::normalize_parsed_codec_for_support_keying(key));
    }
}

TEST_CASE(codecs_that_differ_in_any_parameter_hash_differently)
{
    // Each pair differs in only one parameter.
    Array<Array<StringView, 2>, 7> const codec_string_pairs { {
        { "hev1.31.00000000.L120.00.00.00.00"sv, "hev1.31.00000000.L120.01.00.00.00"sv },
        { "hvc1.1.6.L93.B0"sv, "hvc1.1.4.L93.B0"sv },
        { "hvc1.1.6.L93.B0"sv, "hvc1.1.6.H93.B0"sv },
        { "avc1.4d401e"sv, "avc1.4d001e"sv },
        { "av01.0.05M.08"sv, "av01.0.08M.08"sv },
        { "vp09.00.41.08"sv, "vp09.00.10.08"sv },
        { "mp4a.40.2"sv, "mp4a.40.5"sv },
    } };
    for (auto const& codec_strings : codec_string_pairs) {
        auto first = Media::parse_codec_parameters_string(codec_strings[0]).value();
        auto second = Media::parse_codec_parameters_string(codec_strings[1]).value();
        EXPECT(first != second);
        EXPECT_NE(first.hash(), second.hash());
    }
}

TEST_CASE(a_configuration_record_on_a_frame_describes_its_stream)
{
    // A vpcC payload for profile 2, 10-bit 4:2:0, which begins after the box's version and flags.
    Array<u8, 8> configuration_record { 2, 31, (10 << 4) | (1 << 1), 1, 1, 1, 0, 0 };
    auto frame = vp9_coded_frame({}, configuration_record.span());

    auto parsed = Media::parsed_codec_for_coded_frame(frame, Media::ParsedCodec { Media::CodecID::VP9 });
    EXPECT_EQ(parsed.codec_id(), Media::CodecID::VP9);
    VERIFY(parsed.vp9_parameters().has_value());
    EXPECT_EQ(parsed.vp9_parameters()->profile, 2);
    EXPECT_EQ(parsed.vp9_parameters()->bit_depth, 10);
}

TEST_CASE(the_container_describes_a_stream_that_carries_no_record)
{
    auto frame = vp9_coded_frame({});
    auto container_codec = Media::ParsedCodec { Media::Codecs::VP9::Parameters { .profile = 1, .level = 10, .bit_depth = 8, .color_parameters = {} } };

    auto parsed = Media::parsed_codec_for_coded_frame(frame, container_codec);
    VERIFY(parsed.vp9_parameters().has_value());
    EXPECT_EQ(parsed.vp9_parameters()->profile, 1);
}

TEST_CASE(a_stream_neither_the_frame_nor_the_container_describes_is_read_from_its_bitstream)
{
    auto file = MUST(Core::File::open("./vp9_in_webm.webm"sv, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video));
    VERIFY(track.has_value());
    MUST(demuxer->create_context_for_track(*track));
    auto coded_frame = MUST(demuxer->get_next_sample_for_track(*track));

    // Nothing but the bitstream is offered, so the profile can only have come from the frame header.
    auto parsed = Media::parsed_codec_for_coded_frame(coded_frame, Media::ParsedCodec { Media::CodecID::VP9 });
    VERIFY(parsed.vp9_parameters().has_value());
    EXPECT_EQ(parsed.vp9_parameters()->profile, 0);
    EXPECT_EQ(parsed.vp9_parameters()->bit_depth, 8);
}

TEST_CASE(codec_strings_are_written_back_as_they_are_read)
{
    for (auto codec_string : {
             "vp8"sv,
             "opus"sv,
             "flac"sv,
             "pcm-s16"sv,
             "vp09.00.10.08"sv,
             "vp09.02.10.10.01.09.16.09.01"sv,
             "vp09.01.20.08.03.01.01.01.00"sv,
             "av01.0.05M.08"sv,
             "av01.0.08M.10.0.110.09.16.09.0"sv,
             "av01.2.12H.12.0.100.01.01.01.1"sv,
             "avc1.64001f"sv,
             "avc1.4d401e"sv,
             "hvc1.1.6.L93.B0"sv,
             "hvc1.2.4.H120.90"sv,
             "hvc1.A4.10.L120"sv,
             "mp4a.40.2"sv,
             "mp4a.67"sv,
         }) {
        auto codec = Media::parse_codec_parameters_string(codec_string);
        if (!codec.has_value()) {
            FAIL(ByteString::formatted("{} was not parsed", codec_string));
            continue;
        }
        EXPECT_EQ(Media::codec_parameters_string(*codec), codec_string);
    }
}

TEST_CASE(optional_codec_parameters_are_left_out_when_they_are_their_defaults)
{
    auto vp9 = Media::parse_codec_parameters_string("vp09.00.10.08.01.01.01.01.00"sv);
    VERIFY(vp9.has_value());
    EXPECT_EQ(Media::codec_parameters_string(*vp9), "vp09.00.10.08"sv);

    auto av1 = Media::parse_codec_parameters_string("av01.0.05M.08.0.110.01.01.01.0"sv);
    VERIFY(av1.has_value());
    EXPECT_EQ(Media::codec_parameters_string(*av1), "av01.0.05M.08"sv);

    auto h265 = Media::parse_codec_parameters_string("hvc1.1.40000000.L60.80.0.0.0.0.0"sv);
    VERIFY(h265.has_value());
    EXPECT_EQ(Media::codec_parameters_string(*h265), "hvc1.1.40000000.L60.80"sv);
}

static Media::CodedFrame first_video_frame_of(StringView path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto stream = Media::IncrementallyPopulatedStream::create_from_buffer(MUST(file->read_until_eof()));
    auto demuxer = MUST(Media::create_demuxer(stream));
    auto track = MUST(demuxer->get_preferred_track_for_type(Media::TrackType::Video)).release_value();
    MUST(demuxer->create_context_for_track(track));
    return MUST(demuxer->get_next_sample_for_track(track));
}

TEST_CASE(an_in_band_sequence_header_describes_the_codec_like_the_configuration_record)
{
    auto frame = first_video_frame_of("./av1_in_webm.webm"sv);
    auto configured_codec = Media::parse_configuration_record(frame.codec_id(), frame.new_codec_configuration().value());
    VERIFY(configured_codec.has_value());

    auto tracker = MUST(Media::Codecs::StreamFormatTracker::create(Media::ParsedCodec { frame.codec_id() }, {}));
    EXPECT(!tracker->parsed_codec().has_parameters());
    auto frame_without_configuration = Media::CodedFrame { frame.codec_id(), frame.presentation_timestamp(), frame.decode_timestamp(), frame.duration(), frame.flags(), MUST(FixedArray<u8>::create(frame.data())) };
    EXPECT(MUST(tracker->apply_coded_frame(frame_without_configuration)));
    EXPECT_EQ(Media::codec_parameters_string(tracker->parsed_codec()), Media::codec_parameters_string(*configured_codec));
    EXPECT(!MUST(tracker->apply_coded_frame(frame_without_configuration)));
}

// A stream may repeat its parameter sets in band, so a frame is given the configuration record's own ahead of its slices.
template<typename Codec>
static void check_in_band_sequence_parameter_set(StringView path)
{
    auto frame = first_video_frame_of(path);
    auto configuration = frame.new_codec_configuration().value();
    auto configured_codec = Media::parse_configuration_record(frame.codec_id(), configuration);
    VERIFY(configured_codec.has_value());
    auto parameter_sets = Codec::parse_parameter_sets_from_configuration_record(configuration);
    VERIFY(parameter_sets.has_value() && !parameter_sets->sequence.is_empty());

    // Without a configuration, the tracker reads NAL units with four-byte lengths.
    ByteBuffer data;
    auto append_nal_unit = [&](ReadonlyBytes nal_unit) {
        for (auto shift = 24; shift >= 0; shift -= 8)
            data.append(static_cast<u8>(nal_unit.size() >> shift));
        data.append(nal_unit);
    };
    auto append_frame_nal_units = [&] {
        Media::Codecs::NALUnitIterator iterator { frame.data(), parameter_sets->nal_unit_length_size };
        for (auto nal_unit = iterator.next(); nal_unit.has_value(); nal_unit = iterator.next())
            append_nal_unit(*nal_unit);
        VERIFY(!iterator.has_error());
    };
    auto frame_of = [&](ByteBuffer const& data) {
        return Media::CodedFrame { frame.codec_id(), frame.presentation_timestamp(), frame.decode_timestamp(), frame.duration(), frame.flags(), MUST(FixedArray<u8>::create(data.bytes())) };
    };

    auto tracker = MUST(Media::Codecs::StreamFormatTracker::create(Media::ParsedCodec { frame.codec_id() }, {}));
    append_frame_nal_units();
    EXPECT(!MUST(tracker->apply_coded_frame(frame_of(data))));
    EXPECT(!tracker->parsed_codec().has_parameters());

    data.clear();
    append_nal_unit(parameter_sets->sequence.first());
    append_frame_nal_units();
    EXPECT(MUST(tracker->apply_coded_frame(frame_of(data))));
    EXPECT_EQ(Media::codec_parameters_string(tracker->parsed_codec()), Media::codec_parameters_string(*configured_codec));

    auto configured_tracker = MUST(Media::Codecs::StreamFormatTracker::create(Media::ParsedCodec { frame.codec_id() }, configuration));
    EXPECT_EQ(Media::codec_parameters_string(configured_tracker->parsed_codec()), Media::codec_parameters_string(*configured_codec));
}

TEST_CASE(an_in_band_sequence_parameter_set_describes_the_codec_like_the_configuration_record)
{
    check_in_band_sequence_parameter_set<Media::Codecs::H264>("./avc.mp4"sv);
    check_in_band_sequence_parameter_set<Media::Codecs::H265>("./hevc_10bit.mp4"sv);
    check_in_band_sequence_parameter_set<Media::Codecs::H265>("./hevc_open_gop.mp4"sv);
}

TEST_CASE(vp9_frame_headers_keep_the_configured_values_they_cannot_carry)
{
    auto frame = first_video_frame_of("./vp9_in_webm.webm"sv);
    auto configured_codec = Media::ParsedCodec { Media::Codecs::VP9::Parameters {
        .profile = 2,
        .level = 31,
        .bit_depth = 10,
        .color_parameters = { .subsampling = Media::Subsampling::yuv420(), .cicp = { Media::ColorPrimaries::BT2020, Media::TransferCharacteristics::SMPTE2084, Media::MatrixCoefficients::BT2020NonConstantLuminance, Media::VideoFullRangeFlag::Full } },
    } };
    auto tracker = MUST(Media::Codecs::StreamFormatTracker::create(configured_codec, {}));
    EXPECT(MUST(tracker->apply_coded_frame(frame)));

    auto const& parameters = tracker->parsed_codec().vp9_parameters().value();
    EXPECT_EQ(parameters.profile, 0);
    EXPECT_EQ(parameters.bit_depth, 8);
    EXPECT_EQ(parameters.level.value(), 31);
    EXPECT_EQ(parameters.color_parameters.cicp.color_primaries(), Media::ColorPrimaries::BT2020);
    EXPECT_EQ(parameters.color_parameters.cicp.transfer_characteristics(), Media::TransferCharacteristics::SMPTE2084);
    EXPECT_EQ(parameters.color_parameters.cicp.video_full_range_flag(), Media::VideoFullRangeFlag::Studio);
}

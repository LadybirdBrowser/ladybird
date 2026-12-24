/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::frame_flags::FrameFlags;
use ak::time::Duration;

fn vp9_coded_frame(data: &[u8], configuration_record: Option<&[u8]>) -> CodedFrame {
    CodedFrame::new(
        CodecID::VP9,
        Duration::zero(),
        Duration::zero(),
        Duration::zero(),
        FrameFlags::Keyframe,
        data.into(),
        configuration_record.map(Into::into),
    )
}

fn parse(codec_string: &str) -> Option<ParsedCodec> {
    parse_codec_parameters_string(codec_string)
}

#[test]
fn simple_codec_strings() {
    for (codec_string, codec_id) in [
        ("vp8", CodecID::VP8),
        ("vp8.0", CodecID::VP8),
        ("mp3", CodecID::MP3),
        ("theora", CodecID::Theora),
        ("vorbis", CodecID::Vorbis),
        ("opus", CodecID::Opus),
        ("Opus", CodecID::Opus),
        ("flac", CodecID::FLAC),
        ("fLaC", CodecID::FLAC),
        ("pcm-u8", CodecID::U8),
        ("pcm-s16", CodecID::S16LE),
        ("pcm-s24", CodecID::S24LE),
        ("pcm-s32", CodecID::S32LE),
        ("pcm-f32", CodecID::F32LE),
        ("alaw", CodecID::ALaw),
        ("ulaw", CodecID::MuLaw),
    ] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), codec_id);
        assert!(!codec.has_parameters());
    }
}

#[test]
fn vp9_legacy_codec_string() {
    for codec_string in ["vp9", "vp9.0"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), CodecID::VP9);
        assert!(!codec.has_parameters());
    }
}

#[test]
fn vp9_codec_parameters() {
    let codec = parse("vp09.02.10.10.01.09.16.09.01");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    assert_eq!(codec.codec_id(), CodecID::VP9);
    assert!(codec.has_parameters());

    let parameters = codec.vp9_parameters().unwrap();
    assert_eq!(parameters.profile, 2);
    assert_eq!(parameters.level, Some(10));
    assert_eq!(parameters.bit_depth, 10);
    assert!(parameters.color_parameters.subsampling == Subsampling::yuv420());
    assert_eq!(
        parameters.color_parameters.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        parameters.color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
    assert_eq!(
        parameters.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::BT2020NonConstantLuminance
    );
    assert_eq!(
        parameters.color_parameters.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Full
    );

    let codec = parse("vp09.00.41.08");
    assert!(codec.is_some());
    let color_parameters = codec.unwrap().vp9_parameters().unwrap().color_parameters;
    assert!(color_parameters.subsampling == Subsampling::yuv420());
    assert_eq!(color_parameters.cicp.color_primaries(), ColorPrimaries::BT709);
    assert_eq!(
        color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::BT709
    );
    assert_eq!(color_parameters.cicp.matrix_coefficients(), MatrixCoefficients::BT709);
    assert_eq!(
        color_parameters.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Studio
    );

    // A string may state Unspecified, which is preserved rather than resolved to the omitted-field defaults.
    let codec = parse("vp09.00.41.08.01.02.02.02.00");
    assert!(codec.is_some());
    let color_parameters = codec.unwrap().vp9_parameters().unwrap().color_parameters;
    assert_eq!(color_parameters.cicp.color_primaries(), ColorPrimaries::Unspecified);
    assert_eq!(
        color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
    assert_eq!(
        color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );

    let codec = parse("vp09.01.41.08.03.22.18.14.00");
    assert!(codec.is_some());
    let color_parameters = codec.unwrap().vp9_parameters().unwrap().color_parameters;
    assert_eq!(color_parameters.cicp.color_primaries(), ColorPrimaries::EBU3213);
    assert_eq!(
        color_parameters.cicp.transfer_characteristics(),
        TransferCharacteristics::HLG
    );
    assert_eq!(color_parameters.cicp.matrix_coefficients(), MatrixCoefficients::ICtCp);
}

#[test]
fn invalid_vp9_codec_parameters() {
    assert!(parse("vp09").is_none());
    assert!(parse("vp09.00.41").is_none());
    assert!(parse("vp09.00.41.08.01").is_none());
    assert!(parse("vp09.04.41.08").is_none());
    assert!(parse("vp09.00.42.08").is_none());
    assert!(parse("vp09.00.41.09").is_none());
    assert!(parse("vp09.00.41.08.04.01.01.01.00").is_none());
    assert!(parse("vp09.00.41.08.01.03.01.01.00").is_none());
    assert!(parse("vp09.00.41.08.01.01.03.01.00").is_none());
    assert!(parse("vp09.00.41.08.01.01.01.03.00").is_none());
    assert!(parse("vp09.00.41.08.01.01.01.01.02").is_none());
}

#[test]
fn av1_codec_parameters() {
    let codec = parse("av01.0.05M.08");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    assert_eq!(codec.codec_id(), CodecID::AV1);
    assert!(codec.has_parameters());

    let parameters = codec.av1_parameters().unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.level, 5);
    assert!(parameters.tier == av1::Tier::Main);
    assert_eq!(parameters.bit_depth, 8);

    // Omitting the optional fields assumes the values that the codecs parameter table lists.
    assert!(!parameters.optional_fields.monochrome);
    assert!(parameters.optional_fields.subsampling == Subsampling::yuv420());
    assert_eq!(parameters.optional_fields.chroma_sample_position, 0);
    assert_eq!(parameters.optional_fields.cicp.color_primaries(), ColorPrimaries::BT709);
    assert_eq!(
        parameters.optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::BT709
    );
    assert_eq!(
        parameters.optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::BT709
    );
    assert_eq!(
        parameters.optional_fields.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Studio
    );

    let codec = parse("av01.0.08M.10.0.110.09.16.09.0");
    assert!(codec.is_some());
    let optional_fields = codec.unwrap().av1_parameters().unwrap().optional_fields;
    assert!(!optional_fields.monochrome);
    assert!(optional_fields.subsampling == Subsampling::yuv420());
    assert_eq!(optional_fields.chroma_sample_position, 0);
    assert_eq!(optional_fields.cicp.color_primaries(), ColorPrimaries::BT2020);
    assert_eq!(
        optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::SMPTE2084
    );
    assert_eq!(
        optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::BT2020NonConstantLuminance
    );
    assert_eq!(optional_fields.cicp.video_full_range_flag(), VideoFullRangeFlag::Studio);

    // A string may state Unspecified, which is preserved rather than resolved to the omitted-field defaults.
    let codec = parse("av01.0.05M.08.0.110.02.02.02.0");
    assert!(codec.is_some());
    let optional_fields = codec.unwrap().av1_parameters().unwrap().optional_fields;
    assert_eq!(optional_fields.cicp.color_primaries(), ColorPrimaries::Unspecified);
    assert_eq!(
        optional_fields.cicp.transfer_characteristics(),
        TransferCharacteristics::Unspecified
    );
    assert_eq!(
        optional_fields.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );

    assert!(parse("av01.0.05M.08garbage").is_some());
    assert!(parse("av01.0.08M.10.0.110.09.16.09.0garbage").is_some());
}

#[test]
fn invalid_av1_codec_parameters() {
    assert!(parse("av01").is_none());
    assert!(parse("av01.0.05M").is_none());
    assert!(parse("av01.0.05M.080").is_none());
    assert!(parse("av01.0.05M.08.garbage").is_none());
    assert!(parse("av01.0.05M.08a").is_none());
    assert!(parse("av01.0.05M.08v").is_none());
    assert!(parse("av01.0.05M.08M").is_none());
    assert!(parse("av01.0.05M.08H").is_none());
    assert!(parse("av01.0.05M.08.0").is_none());
    assert!(parse("av01.3.05M.08").is_none());
    assert!(parse("av01.2.08M.12.0.010.01.01.01.0").is_none());
    assert!(parse("av01.0.24M.08").is_none());
    assert!(parse("av01.0.05H.08").is_none());
    assert!(parse("av01.0.05M.12").is_none());
    assert!(parse("av01.0.08M.10.0.110.03.01.01.0").is_none());
}

#[test]
fn h264_codec_parameters() {
    for codec_string in ["avc1", "avc3"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), CodecID::H264);
        assert!(!codec.has_parameters());
    }

    for codec_string in ["avc1.4D401E", "avc1.4d401e"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), CodecID::H264);
        assert!(codec.has_parameters());
        assert_eq!(codec.h264_parameters().unwrap().profile_idc, 0x4d);
        assert_eq!(codec.h264_parameters().unwrap().constraint_set_flags, 0x40);
        assert_eq!(codec.h264_parameters().unwrap().level_idc, 0x1e);
    }
}

#[test]
fn invalid_h264_codec_parameters() {
    assert!(parse("avc1.").is_none());
    assert!(parse("avc1.64002").is_none());
    assert!(parse("avc1.640028.1").is_none());
    assert!(parse("avc1.64002g").is_none());
}

#[test]
fn h265_codec_parameters() {
    for codec_string in ["hvc1.1.6.L93.B0", "hev1.1.6.L93.B0"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), CodecID::H265);
        assert!(codec.has_parameters());

        let parameters = codec.h265_parameters().unwrap();
        assert_eq!(parameters.profile_space, 0);
        assert_eq!(parameters.profile_idc, 1);
        assert_eq!(parameters.profile_compatibility_flags, 0x6u32);
        assert!(!parameters.tier_flag);
        assert_eq!(parameters.level_idc, 93);
        assert_eq!(parameters.constraint_indicator_flags, [0xb0, 0, 0, 0, 0, 0]);
    }

    let codec = parse("hvc1.A12.80000000.H255.90.12.34.56.78.9a");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    let parameters = codec.h265_parameters().unwrap();
    assert_eq!(parameters.profile_space, 1);
    assert_eq!(parameters.profile_idc, 12);
    assert_eq!(parameters.profile_compatibility_flags, 0x80000000u32);
    assert!(parameters.tier_flag);
    assert_eq!(parameters.level_idc, 255);
    assert_eq!(
        parameters.constraint_indicator_flags,
        [0x90, 0x12, 0x34, 0x56, 0x78, 0x9a]
    );

    let codec = parse("hvc1.2.4.L153");
    assert!(codec.is_some());
    assert_eq!(
        codec.unwrap().h265_parameters().unwrap().constraint_indicator_flags,
        [0u8; 6]
    );

    let codec = parse("hvc1.1.40000000.L60.80.0.0.0.0.0");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    assert_eq!(codec.h265_parameters().unwrap().profile_idc, 1);
    assert_eq!(
        codec.h265_parameters().unwrap().profile_compatibility_flags,
        0x40000000u32
    );
    assert_eq!(codec.h265_parameters().unwrap().level_idc, 60);
    assert_eq!(
        codec.h265_parameters().unwrap().constraint_indicator_flags,
        [0x80, 0, 0, 0, 0, 0]
    );
}

#[test]
fn invalid_h265_codec_parameters() {
    assert!(parse("hvc1").is_none());
    assert!(parse("hvc1.32.6.L93.B0").is_none());
    assert!(parse("hvc1.1.123456789.L93.B0").is_none());
    assert!(parse("hvc1.1.6.M93.B0").is_none());
    assert!(parse("hvc1.1.6.L256.B0").is_none());
    assert!(parse("hvc1.1.6.L93.B0.00.00.00.00.00.00").is_none());
    assert!(parse("hvc1.1.6.L93.100").is_none());
    assert!(parse("hvc1.1.6.L93.B0garbage").is_none());
}

#[test]
fn mpeg_4_audio_codec_parameters() {
    let codec = parse("mp4a.40");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    assert_eq!(codec.codec_id(), CodecID::AAC);
    assert!(codec.has_parameters());
    assert_eq!(codec.aac_parameters().unwrap().object_type_indication, 0x40);
    assert!(codec.aac_parameters().unwrap().audio_object_type.is_none());

    let codec = parse("mp4a.40.02");
    assert!(codec.is_some());
    assert_eq!(codec.unwrap().aac_parameters().unwrap().audio_object_type, Some(2u32));

    let codec = parse("mp4a.67");
    assert!(codec.is_some());
    let codec = codec.unwrap();
    assert_eq!(codec.codec_id(), CodecID::AAC);
    assert_eq!(codec.aac_parameters().unwrap().object_type_indication, 0x67);

    for codec_string in ["mp4a.69", "mp4a.6B", "mp4a.6b"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        let codec = codec.unwrap();
        assert_eq!(codec.codec_id(), CodecID::MP3);
        assert!(!codec.has_parameters());
    }
}

#[test]
fn invalid_mpeg_4_audio_codec_parameters() {
    assert!(parse("mp4a").is_none());
    assert!(parse("mp4a.4").is_none());
    assert!(parse("mp4a.400").is_none());
    assert!(parse("mp4a.40.").is_none());
    assert!(parse("mp4a.40.2.1").is_none());
    assert!(parse("mp4a.67.2").is_none());
}

#[test]
fn fully_specified_codec_parameters() {
    for codec_string in ["mp4a.40", "avc1"] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        assert!(!codec.unwrap().is_fully_specified());
    }

    for codec_string in [
        "mp4a.40.2",
        "mp4a.67",
        "av01.0.05M.08",
        "avc1.4d401e",
        "hvc1.1.6.L93.B0",
        "vp9",
        "vp09.00.41.08",
        "opus",
    ] {
        let codec = parse(codec_string);
        assert!(codec.is_some());
        assert!(codec.unwrap().is_fully_specified());
    }
}

#[test]
fn unrecognized_profiles_share_one_support_key() {
    let support_key_for = |codec_string: &str| normalize_parsed_codec_for_support_keying(&parse(codec_string).unwrap());

    let cases = [
        ("avc1.860028", "avc1.8b0033", "avc1.42001e"),
        (
            "hev1.31.00000000.L120.00.00.00.00",
            "hvc1.9.200.H153.90.12",
            "hvc1.1.6.L93.B0",
        ),
    ];
    for (unrecognized_profile, other_unrecognized_profile, recognized_profile) in cases {
        let key = support_key_for(unrecognized_profile);
        assert!(key == support_key_for(other_unrecognized_profile));
        assert!(key != support_key_for(recognized_profile));
        // The shared key has to stay unrecognized, or it would be answered for a real profile.
        assert!(key == normalize_parsed_codec_for_support_keying(&key));
    }
}

#[test]
fn every_video_format_has_its_support_key_enumerated() {
    let keys = all_video_support_keys();
    for (index, key) in keys.iter().enumerate() {
        assert!(*key == normalize_parsed_codec_for_support_keying(key));
        assert!(!keys[..index].contains(key));
    }

    let is_enumerated = |codec: &ParsedCodec| keys.contains(&normalize_parsed_codec_for_support_keying(codec));
    for codec_id in ALL_CODEC_IDS {
        assert_eq!(
            is_enumerated(&ParsedCodec::new(codec_id)),
            track_type_from_codec_id(codec_id) == TrackType::Video
        );
    }

    // Every codec string of these shapes that is valid has its key among those enumerated.
    let mut codec_strings = Vec::new();
    for profile in 0..=9 {
        for bit_depth in 0..=16 {
            codec_strings.push(format!("vp09.{profile:02}.41.{bit_depth:02}"));
            codec_strings.push(format!("av01.{profile}.05M.{bit_depth:02}"));
            for subsampling in 0..=9 {
                codec_strings.push(format!(
                    "vp09.{profile:02}.41.{bit_depth:02}.{subsampling:02}.01.01.01.00"
                ));
            }
            for monochrome in 0..=1 {
                for subsampling in ["000", "100", "110", "111", "112", "113", "010"] {
                    codec_strings.push(format!(
                        "av01.{profile}.05M.{bit_depth:02}.{monochrome}.{subsampling}.01.01.01.0"
                    ));
                }
            }
        }
    }
    for profile in 0..=255 {
        for constraint_flags in [0x00, 0x40, 0x80] {
            codec_strings.push(format!("avc1.{profile:02x}{constraint_flags:02x}1e"));
        }
    }
    for profile in 0..=31 {
        for constraint_flags in 0..=255 {
            codec_strings.push(format!("hvc1.{profile}.10.L93.{constraint_flags:02x}.8"));
        }
    }
    let codecs: Vec<ParsedCodec> = codec_strings.iter().filter_map(|string| parse(string)).collect();
    for codec_id in [CodecID::VP9, CodecID::AV1, CodecID::H264, CodecID::H265] {
        assert!(codecs.iter().any(|codec| codec.codec_id() == codec_id));
    }
    assert!(codecs.iter().all(is_enumerated));
}

#[test]
fn codecs_that_differ_in_any_parameter_are_not_equal() {
    // Each pair differs in only one parameter.
    let codec_string_pairs = [
        ["hev1.31.00000000.L120.00.00.00.00", "hev1.31.00000000.L120.01.00.00.00"],
        ["hvc1.1.6.L93.B0", "hvc1.1.4.L93.B0"],
        ["hvc1.1.6.L93.B0", "hvc1.1.6.H93.B0"],
        ["avc1.4d401e", "avc1.4d001e"],
        ["av01.0.05M.08", "av01.0.08M.08"],
        ["vp09.00.41.08", "vp09.00.10.08"],
        ["mp4a.40.2", "mp4a.40.5"],
    ];
    for codec_strings in codec_string_pairs {
        let first = parse(codec_strings[0]).unwrap();
        let second = parse(codec_strings[1]).unwrap();
        assert!(first != second);
        assert!(first == parse(codec_strings[0]).unwrap());
        assert_eq!(hash_of(&first), hash_of(&parse(codec_strings[0]).unwrap()));
    }
}

#[test]
fn a_configuration_record_on_a_frame_describes_its_stream() {
    // A vpcC payload for profile 2, 10-bit 4:2:0, which begins after the box's version and flags.
    let configuration_record: [u8; 8] = [2, 31, (10 << 4) | (1 << 1), 1, 1, 1, 0, 0];
    let frame = vp9_coded_frame(&[], Some(&configuration_record));

    let parsed = parsed_codec_for_coded_frame(&frame, &ParsedCodec::new(CodecID::VP9));
    assert_eq!(parsed.codec_id(), CodecID::VP9);
    assert!(parsed.vp9_parameters().is_some());
    assert_eq!(parsed.vp9_parameters().unwrap().profile, 2);
    assert_eq!(parsed.vp9_parameters().unwrap().bit_depth, 10);
}

#[test]
fn the_container_describes_a_stream_that_carries_no_record() {
    let frame = vp9_coded_frame(&[], None);
    let container_codec = ParsedCodec::from_vp9(vp9::Parameters {
        profile: 1,
        level: Some(10),
        bit_depth: 8,
        color_parameters: vp9::ColorParameters::default(),
    });

    let parsed = parsed_codec_for_coded_frame(&frame, &container_codec);
    assert!(parsed.vp9_parameters().is_some());
    assert_eq!(parsed.vp9_parameters().unwrap().profile, 1);
}

#[test]
fn codec_strings_are_written_back_as_they_are_read() {
    for codec_string in [
        "vp8",
        "opus",
        "flac",
        "pcm-s16",
        "vp09.00.10.08",
        "vp09.02.10.10.01.09.16.09.01",
        "vp09.01.20.08.03.01.01.01.00",
        "av01.0.05M.08",
        "av01.0.08M.10.0.110.09.16.09.0",
        "av01.2.12H.12.0.100.01.01.01.1",
        "avc1.64001f",
        "avc1.4d401e",
        "hvc1.1.6.L93.B0",
        "hvc1.2.4.H120.90",
        "hvc1.A4.10.L120",
        "mp4a.40.2",
        "mp4a.67",
    ] {
        let Some(codec) = parse(codec_string) else {
            panic!("{codec_string} was not parsed");
        };
        assert_eq!(codec_parameters_string(&codec), codec_string);
    }
}

#[test]
fn optional_codec_parameters_are_left_out_when_they_are_their_defaults() {
    let vp9 = parse("vp09.00.10.08.01.01.01.01.00");
    assert!(vp9.is_some());
    assert_eq!(codec_parameters_string(&vp9.unwrap()), "vp09.00.10.08");

    let av1 = parse("av01.0.05M.08.0.110.01.01.01.0");
    assert!(av1.is_some());
    assert_eq!(codec_parameters_string(&av1.unwrap()), "av01.0.05M.08");

    let h265 = parse("hvc1.1.40000000.L60.80.0.0.0.0.0");
    assert!(h265.is_some());
    assert_eq!(codec_parameters_string(&h265.unwrap()), "hvc1.1.40000000.L60.80");
}

fn encode(codec: &ParsedCodec) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(codec).unwrap();
    encoder.finish().0
}

fn decode(bytes: &[u8]) -> Result<ParsedCodec, DecodeError> {
    Decoder::new(bytes, []).decode::<ParsedCodec>()
}

#[test]
fn codecs_without_parameters_go_as_their_id_and_a_false_flag() {
    let codec = ParsedCodec::new(CodecID::Opus);
    let expected = [CodecID::Opus as u8, 0];
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));

    let codec = ParsedCodec::new(CodecID::H264);
    let expected = [CodecID::H264 as u8, 0];
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));
}

#[test]
fn aac_parameters_go_as_their_fields() {
    let codec = parse("mp4a.40.2").unwrap();
    let mut expected = vec![6u8, 1, 0x40, 1];
    expected.extend_from_slice(&2u32.to_ne_bytes());
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));

    let codec = parse("mp4a.67").unwrap();
    let expected = [6u8, 1, 0x67, 0];
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));
}

#[test]
fn h264_parameters_go_as_their_fields() {
    let codec = parse("avc1.4d401e").unwrap();
    let expected = [3u8, 1, 0x4d, 0x40, 0x1e];
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));
}

fn h265_bytes(profile_space: u8, tier_flag: u8) -> Vec<u8> {
    let mut bytes = vec![4u8, 1, 0x90, 0x12, 0x34, 0x56, 0x78, 0x9a];
    bytes.extend_from_slice(&0x80000000u32.to_ne_bytes());
    bytes.extend_from_slice(&[profile_space, 12, 255, tier_flag]);
    bytes
}

#[test]
fn h265_parameters_go_as_their_fields() {
    let codec = parse("hvc1.A12.80000000.H255.90.12.34.56.78.9a").unwrap();
    let expected = h265_bytes(1, 1);
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));

    let mut space_three = h265_bytes(3, 0);
    assert_eq!(
        decode(&space_three).unwrap().h265_parameters().unwrap().profile_space,
        3
    );
    space_three[12] = 4;
    assert_eq!(
        decode(&space_three),
        Err(DecodeError::InvalidValue("Invalid H.265 profile space"))
    );

    assert_eq!(decode(&h265_bytes(0, 2)), Err(DecodeError::InvalidBoolean(2)));
}

fn av1_bytes(tier: u8, cicp: [u8; 4]) -> Vec<u8> {
    let mut bytes = vec![7u8, 1, 2, 12, tier, 12, 0, 1, 0, 0];
    bytes.extend_from_slice(&cicp);
    bytes
}

#[test]
fn av1_parameters_go_as_their_fields() {
    let codec = parse("av01.2.12H.12.0.100.01.01.01.1").unwrap();
    let expected = av1_bytes(1, [1, 1, 1, 1]);
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));

    assert!(decode(&av1_bytes(2, [1, 1, 1, 1])).is_err());

    let mut reserved_color = *codec.av1_parameters().unwrap();
    reserved_color.optional_fields.cicp = CodingIndependentCodePoints::new(
        ColorPrimaries::Reserved,
        TransferCharacteristics::Reserved,
        MatrixCoefficients::Reserved,
        VideoFullRangeFlag::Full,
    );
    let reserved_color = ParsedCodec::from_av1(reserved_color);
    let expected = av1_bytes(1, [3, 3, 3, 1]);
    assert_eq!(encode(&reserved_color), expected);
    assert_eq!(decode(&expected), Ok(reserved_color));
    assert_eq!(decode(&av1_bytes(1, [200, 255, 15, 1])), Ok(reserved_color));

    let mut invalid_monochrome = av1_bytes(1, [1, 1, 1, 1]);
    invalid_monochrome[6] = 2;
    assert_eq!(decode(&invalid_monochrome), Err(DecodeError::InvalidBoolean(2)));
}

#[test]
fn vp9_parameters_go_as_their_fields() {
    let codec = parse("vp09.02.10.10.01.09.16.09.01").unwrap();
    let expected = [2u8, 1, 2, 1, 10, 10, 1, 1, 9, 16, 9, 1];
    assert_eq!(encode(&codec), expected);
    assert_eq!(decode(&expected), Ok(codec));

    let without_level = ParsedCodec::from_vp9(vp9::Parameters {
        profile: 0,
        level: None,
        bit_depth: 8,
        color_parameters: vp9::ColorParameters::default(),
    });
    let expected = [2u8, 1, 0, 0, 8, 1, 1, 1, 1, 1, 0];
    assert_eq!(encode(&without_level), expected);
    assert_eq!(decode(&expected), Ok(without_level));

    let mut invalid_level_flag = expected;
    invalid_level_flag[3] = 2;
    assert_eq!(decode(&invalid_level_flag), Err(DecodeError::InvalidBoolean(2)));

    let mut unknown_range = expected;
    unknown_range[10] = 3;
    let mut parameters_with_unknown_range = *without_level.vp9_parameters().unwrap();
    parameters_with_unknown_range
        .color_parameters
        .cicp
        .set_video_full_range_flag(VideoFullRangeFlag::Unknown);
    assert_eq!(
        decode(&unknown_range),
        Ok(ParsedCodec::from_vp9(parameters_with_unknown_range))
    );
}

#[test]
fn parameters_for_a_codec_that_has_none_are_refused() {
    assert_eq!(
        decode(&[CodecID::Opus as u8, 1]),
        Err(DecodeError::InvalidValue("Codec parameters for a codec that has none"))
    );
    assert_eq!(
        decode(&[CodecID::Unknown as u8, 1]),
        Err(DecodeError::InvalidValue("Codec parameters for a codec that has none"))
    );
}

#[test]
fn malformed_codec_headers_are_refused() {
    assert!(decode(&[200, 0]).is_err());
    assert_eq!(decode(&[CodecID::VP8 as u8, 2]), Err(DecodeError::InvalidBoolean(2)));
    assert_eq!(decode(&[CodecID::H264 as u8, 1, 0x4d]), Err(DecodeError::UnexpectedEnd));
}

fn hash_of(codec: &ParsedCodec) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one(codec)
}

#[test]
fn equal_codecs_hash_equal() {
    assert_eq!(
        hash_of(&ParsedCodec::new(CodecID::Opus)),
        hash_of(&ParsedCodec::new(CodecID::Opus))
    );
    assert!(ParsedCodec::new(CodecID::Opus) != ParsedCodec::new(CodecID::Vorbis));
    for codec_string in [
        "hvc1.1.6.L93.B0",
        "avc1.4d401e",
        "av01.0.05M.08",
        "vp09.00.41.08",
        "mp4a.40.2",
    ] {
        let first = parse(codec_string).unwrap();
        let second = parse(codec_string).unwrap();
        assert!(first == second);
        assert_eq!(hash_of(&first), hash_of(&second));
        assert!(first != ParsedCodec::new(first.codec_id()));
    }
}

#[test]
fn bitstream_values_are_adopted_and_the_rest_kept() {
    let mut codec = parse("vp09.02.31.10.01.09.16.09.01").unwrap();
    let frame_codec = ParsedCodec::from_vp9(vp9::Parameters {
        profile: 0,
        level: None,
        bit_depth: 8,
        color_parameters: vp9::ColorParameters {
            subsampling: Subsampling::yuv420(),
            cicp: CodingIndependentCodePoints::new(
                ColorPrimaries::Unspecified,
                TransferCharacteristics::Unspecified,
                MatrixCoefficients::Identity,
                VideoFullRangeFlag::Studio,
            ),
        },
    });
    codec.adopt_specified_values(&frame_codec);
    let parameters = codec.vp9_parameters().unwrap();
    assert_eq!(parameters.profile, 0);
    assert_eq!(parameters.level, Some(31));
    assert_eq!(parameters.bit_depth, 8);
    assert_eq!(
        parameters.color_parameters.cicp.color_primaries(),
        ColorPrimaries::BT2020
    );
    assert_eq!(
        parameters.color_parameters.cicp.matrix_coefficients(),
        MatrixCoefficients::Unspecified
    );
    assert_eq!(
        parameters.color_parameters.cicp.video_full_range_flag(),
        VideoFullRangeFlag::Studio
    );

    let mut codec = ParsedCodec::new(CodecID::VP9);
    codec.adopt_specified_values(&frame_codec);
    assert!(codec == frame_codec);

    let mut codec = parse("avc1.4d401e").unwrap();
    codec.adopt_specified_values(&ParsedCodec::new(CodecID::H264));
    assert_eq!(codec_parameters_string(&codec), "avc1.4d401e");
}

fn annex_b_coded_frame(codec_id: CodecID, nal_units: &[&[u8]], configuration: Option<&[u8]>) -> CodedFrame {
    let mut data: Vec<u8> = Vec::new();
    for nal_unit in nal_units {
        data.extend_from_slice(&[0, 0, 1]);
        data.extend_from_slice(nal_unit);
    }
    CodedFrame::new(
        codec_id,
        Duration::zero(),
        Duration::zero(),
        Duration::zero(),
        FrameFlags::Keyframe,
        data.into(),
        configuration.map(Into::into),
    )
}

#[test]
fn an_h264_stream_without_a_record_is_described_by_the_sequence_parameter_set_in_its_frame() {
    use crate::codecs::h264::tests::AVC_640X360_SEQUENCE_PARAMETER_SET;
    let idr_slice: [u8; 4] = [0x65, 0x88, 0x84, 0x00];
    let sequence_parameter_set = h264::parse_sequence_parameter_set(&AVC_640X360_SEQUENCE_PARAMETER_SET).unwrap();
    let frame = annex_b_coded_frame(
        CodecID::H264,
        &[&AVC_640X360_SEQUENCE_PARAMETER_SET, &idr_slice],
        Some(&[]),
    );

    // The bitstream's SPS takes precedence over what the container says.
    let container_codec = parse_codec_parameters_string("avc1.640028").unwrap();
    let parsed = parsed_codec_for_coded_frame(&frame, &container_codec);
    let parameters = parsed.h264_parameters().unwrap();
    assert_eq!(parameters.profile_idc, sequence_parameter_set.profile_idc);
    assert_eq!(
        parameters.constraint_set_flags,
        sequence_parameter_set.constraint_set_flags
    );
    assert_eq!(parameters.level_idc, sequence_parameter_set.level_idc);
    assert!(coded_frame_describes_its_codec(&frame));

    let frame_without_parameter_sets = annex_b_coded_frame(CodecID::H264, &[&idr_slice], Some(&[]));
    assert!(!coded_frame_describes_its_codec(&frame_without_parameter_sets));
    let continuing_frame = annex_b_coded_frame(CodecID::H264, &[&idr_slice], None);
    assert!(coded_frame_describes_its_codec(&continuing_frame));
}

#[test]
fn an_h265_stream_without_a_record_is_described_by_the_sequence_parameter_set_in_its_frame() {
    use crate::codecs::h265::tests::{
        HEVC_PICTURE_PARAMETER_SET, HEVC_SEQUENCE_PARAMETER_SET, HEVC_VIDEO_PARAMETER_SET,
    };
    let sequence_parameter_set = h265::parse_sequence_parameter_set(&HEVC_SEQUENCE_PARAMETER_SET).unwrap();
    let frame = annex_b_coded_frame(
        CodecID::H265,
        &[
            &HEVC_VIDEO_PARAMETER_SET,
            &HEVC_SEQUENCE_PARAMETER_SET,
            &HEVC_PICTURE_PARAMETER_SET,
        ],
        Some(&[]),
    );

    let parsed = parsed_codec_for_coded_frame(&frame, &ParsedCodec::new(CodecID::H265));
    assert_eq!(*parsed.h265_parameters().unwrap(), sequence_parameter_set.parameters);
    assert!(coded_frame_describes_its_codec(&frame));

    let frame_without_sequence_parameter_set = annex_b_coded_frame(
        CodecID::H265,
        &[&HEVC_VIDEO_PARAMETER_SET, &HEVC_PICTURE_PARAMETER_SET],
        Some(&[]),
    );
    assert!(!coded_frame_describes_its_codec(&frame_without_sequence_parameter_set));
}

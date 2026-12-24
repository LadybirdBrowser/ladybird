/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::{ALL_CODEC_IDS, CodecID, track_type_from_codec_id};
use crate::codecs::nal_unit::{AnnexBNALUnitIterator, configuration_is_annex_b};
use crate::codecs::{aac, av1, h264, h265, mpeg4_audio, vp9};
use crate::coded_frame::CodedFrame;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, MatrixCoefficients, VideoFullRangeFlag,
};
use crate::subsampling::Subsampling;
use crate::track_type::TrackType;
use ak::GenericLexer;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::fmt::Write;

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Parameters {
    AAC(aac::Parameters),
    AV1(av1::Parameters),
    H264(h264::Parameters),
    H265(h265::Parameters),
    VP9(vp9::Parameters),
}

impl Parameters {
    fn aac(&self) -> &aac::Parameters {
        let Parameters::AAC(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn av1(&self) -> &av1::Parameters {
        let Parameters::AV1(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn av1_mut(&mut self) -> &mut av1::Parameters {
        let Parameters::AV1(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn h264(&self) -> &h264::Parameters {
        let Parameters::H264(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn h265(&self) -> &h265::Parameters {
        let Parameters::H265(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn vp9(&self) -> &vp9::Parameters {
        let Parameters::VP9(parameters) = self else {
            unreachable!()
        };
        parameters
    }

    fn vp9_mut(&mut self) -> &mut vp9::Parameters {
        let Parameters::VP9(parameters) = self else {
            unreachable!()
        };
        parameters
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ParsedCodec {
    codec_id: CodecID,
    parameters: Option<Parameters>,
}

impl ParsedCodec {
    pub const fn new(codec_id: CodecID) -> Self {
        Self {
            codec_id,
            parameters: None,
        }
    }

    pub const fn from_aac(parameters: aac::Parameters) -> Self {
        Self {
            codec_id: CodecID::AAC,
            parameters: Some(Parameters::AAC(parameters)),
        }
    }

    pub const fn from_h264(parameters: h264::Parameters) -> Self {
        Self {
            codec_id: CodecID::H264,
            parameters: Some(Parameters::H264(parameters)),
        }
    }

    pub const fn from_h265(parameters: h265::Parameters) -> Self {
        Self {
            codec_id: CodecID::H265,
            parameters: Some(Parameters::H265(parameters)),
        }
    }

    pub const fn from_av1(parameters: av1::Parameters) -> Self {
        Self {
            codec_id: CodecID::AV1,
            parameters: Some(Parameters::AV1(parameters)),
        }
    }

    pub const fn from_vp9(parameters: vp9::Parameters) -> Self {
        Self {
            codec_id: CodecID::VP9,
            parameters: Some(Parameters::VP9(parameters)),
        }
    }

    pub const fn codec_id(&self) -> CodecID {
        self.codec_id
    }

    pub const fn has_parameters(&self) -> bool {
        self.parameters.is_some()
    }

    // Takes the values that the other description of the same codec specifies, such as one read from a bitstream that
    // carries only some of them. A description of another codec replaces this one.
    pub fn adopt_specified_values(&mut self, other: &ParsedCodec) {
        if other.codec_id != self.codec_id || self.parameters.is_none() {
            *self = *other;
            return;
        }
        let Some(other_stored_parameters) = &other.parameters else {
            return;
        };

        let drop_identity_matrix_of_subsampled_layout =
            |cicp: &mut CodingIndependentCodePoints, subsampling: Subsampling| {
                if cicp.matrix_coefficients() == MatrixCoefficients::Identity && subsampling != Subsampling::yuv444() {
                    cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
                }
            };

        let stored_parameters = self.parameters.as_mut().expect("the parameters were checked above");
        match self.codec_id {
            CodecID::VP9 => {
                let parameters = stored_parameters.vp9_mut();
                let other_parameters = other_stored_parameters.vp9();
                parameters.profile = other_parameters.profile;
                if other_parameters.level.is_some() {
                    parameters.level = other_parameters.level;
                }
                parameters.bit_depth = other_parameters.bit_depth;
                parameters.color_parameters.subsampling = other_parameters.color_parameters.subsampling;
                parameters
                    .color_parameters
                    .cicp
                    .adopt_specified_values(other_parameters.color_parameters.cicp);
                drop_identity_matrix_of_subsampled_layout(
                    &mut parameters.color_parameters.cicp,
                    parameters.color_parameters.subsampling,
                );
            }
            CodecID::AV1 => {
                let parameters = stored_parameters.av1_mut();
                let other_parameters = other_stored_parameters.av1();
                let mut cicp = parameters.optional_fields.cicp;
                cicp.adopt_specified_values(other_parameters.optional_fields.cicp);
                *parameters = *other_parameters;
                drop_identity_matrix_of_subsampled_layout(&mut cicp, parameters.optional_fields.subsampling);
                if cicp.matrix_coefficients() == MatrixCoefficients::Identity
                    && cicp.video_full_range_flag() != VideoFullRangeFlag::Full
                {
                    cicp.set_matrix_coefficients(MatrixCoefficients::Unspecified);
                }
                parameters.optional_fields.cicp = cicp;
            }
            _ => {
                *self = *other;
            }
        }
    }

    pub fn is_fully_specified(&self) -> bool {
        match self.codec_id {
            CodecID::AAC => {
                let Some(parameters) = &self.parameters else {
                    return false;
                };
                parameters.aac().is_fully_specified()
            }
            CodecID::AV1 | CodecID::H264 | CodecID::H265 => self.parameters.is_some(),
            _ => true,
        }
    }

    pub fn color_information(&self) -> Option<CodingIndependentCodePoints> {
        let parameters = self.parameters.as_ref()?;
        match self.codec_id {
            CodecID::AV1 => Some(parameters.av1().optional_fields.cicp),
            CodecID::VP9 => Some(parameters.vp9().color_parameters.cicp),
            _ => None,
        }
    }

    pub fn aac_parameters(&self) -> Option<&aac::Parameters> {
        assert!(self.codec_id == CodecID::AAC);
        Some(self.parameters.as_ref()?.aac())
    }

    pub fn h264_parameters(&self) -> Option<&h264::Parameters> {
        assert!(self.codec_id == CodecID::H264);
        Some(self.parameters.as_ref()?.h264())
    }

    pub fn h265_parameters(&self) -> Option<&h265::Parameters> {
        assert!(self.codec_id == CodecID::H265);
        Some(self.parameters.as_ref()?.h265())
    }

    pub fn av1_parameters(&self) -> Option<&av1::Parameters> {
        assert!(self.codec_id == CodecID::AV1);
        Some(self.parameters.as_ref()?.av1())
    }

    pub fn vp9_parameters(&self) -> Option<&vp9::Parameters> {
        assert!(self.codec_id == CodecID::VP9);
        Some(self.parameters.as_ref()?.vp9())
    }
}

fn parse_simple_codec_string(string: &str) -> Option<CodecID> {
    if ["vp8", "vp8.0"].contains(&string) {
        return Some(CodecID::VP8);
    }
    if ["vp9", "vp9.0"].contains(&string) {
        return Some(CodecID::VP9);
    }
    if string == "mp3" {
        return Some(CodecID::MP3);
    }
    if string == "theora" {
        return Some(CodecID::Theora);
    }
    if string == "vorbis" {
        return Some(CodecID::Vorbis);
    }
    if ["opus", "Opus"].contains(&string) {
        return Some(CodecID::Opus);
    }
    if ["flac", "fLaC"].contains(&string) {
        return Some(CodecID::FLAC);
    }
    if string == "pcm-u8" {
        return Some(CodecID::U8);
    }
    if string == "pcm-s16" {
        return Some(CodecID::S16LE);
    }
    if string == "pcm-s24" {
        return Some(CodecID::S24LE);
    }
    if string == "pcm-s32" {
        return Some(CodecID::S32LE);
    }
    if string == "pcm-f32" {
        return Some(CodecID::F32LE);
    }
    if string == "alaw" {
        return Some(CodecID::ALaw);
    }
    if string == "ulaw" {
        return Some(CodecID::MuLaw);
    }
    None
}

pub fn parse_codec_parameters_string(string: &str) -> Option<ParsedCodec> {
    if let Some(codec_id) = parse_simple_codec_string(string) {
        return Some(ParsedCodec::new(codec_id));
    }

    let mut lexer = GenericLexer::new(string.as_bytes());
    if lexer.consume_specific_slice(b"mp4a") {
        let codec = mpeg4_audio::parse_codec_parameters(&mut lexer)?;
        if let mpeg4_audio::Codec::AAC(parameters) = codec {
            return Some(ParsedCodec::from_aac(parameters));
        }
        return Some(ParsedCodec::new(CodecID::MP3));
    }
    if lexer.consume_specific_slice(b"avc1") || lexer.consume_specific_slice(b"avc3") {
        if lexer.is_eof() {
            return Some(ParsedCodec::new(CodecID::H264));
        }
        let parameters = h264::parse_codec_parameters(&mut lexer)?;
        return Some(ParsedCodec::from_h264(parameters));
    }
    if lexer.consume_specific_slice(b"hev1") || lexer.consume_specific_slice(b"hvc1") {
        let parameters = h265::parse_codec_parameters(&mut lexer)?;
        return Some(ParsedCodec::from_h265(parameters));
    }
    if lexer.consume_specific_slice(b"vp09") {
        let parameters = vp9::parse_codec_parameters(&mut lexer)?;
        return Some(ParsedCodec::from_vp9(parameters));
    }
    if lexer.consume_specific_slice(b"av01") {
        let parameters = av1::parse_codec_parameters(&mut lexer)?;
        return Some(ParsedCodec::from_av1(parameters));
    }

    None
}

fn simple_codec_string(codec_id: CodecID) -> &'static str {
    match codec_id {
        CodecID::VP8 => "vp8",
        CodecID::VP9 => "vp9",
        CodecID::AV1 => "av01",
        CodecID::H264 => "avc1",
        CodecID::H265 => "hvc1",
        CodecID::MP3 => "mp3",
        CodecID::AAC => "mp4a",
        CodecID::Theora => "theora",
        CodecID::Vorbis => "vorbis",
        CodecID::Opus => "opus",
        CodecID::FLAC => "flac",
        CodecID::U8 => "pcm-u8",
        CodecID::S16LE => "pcm-s16",
        CodecID::S24LE => "pcm-s24",
        CodecID::S32LE => "pcm-s32",
        CodecID::F32LE => "pcm-f32",
        CodecID::ALaw => "alaw",
        CodecID::MuLaw => "ulaw",
        _ => "unknown",
    }
}

// Writes the codec back as a codecs parameter, in full where the parameters are known.
pub fn codec_parameters_string(codec: &ParsedCodec) -> String {
    if !codec.has_parameters() {
        return simple_codec_string(codec.codec_id()).to_string();
    }

    let mut builder = String::new();
    match codec.codec_id() {
        CodecID::VP9 => {
            let parameters = codec.vp9_parameters().expect("the codec has parameters");
            let _ = write!(
                builder,
                "vp09.{:02}.{:02}.{:02}",
                parameters.profile,
                parameters.level.unwrap_or(0),
                parameters.bit_depth
            );
            // The color fields are left out together when they are all their defaults.
            let color = &parameters.color_parameters;
            if *color == vp9::ColorParameters::default() {
                return builder;
            }
            let Some(chroma_subsampling) = vp9::chroma_subsampling_of(color.subsampling) else {
                return builder;
            };
            let _ = write!(
                builder,
                ".{:02}.{:02}.{:02}.{:02}.{:02}",
                chroma_subsampling as u8,
                color.cicp.color_primaries() as u8,
                color.cicp.transfer_characteristics() as u8,
                color.cicp.matrix_coefficients() as u8,
                if color.cicp.video_full_range_flag() == VideoFullRangeFlag::Full {
                    1
                } else {
                    0
                }
            );
        }
        CodecID::AV1 => {
            let parameters = codec.av1_parameters().expect("the codec has parameters");
            let _ = write!(
                builder,
                "av01.{}.{:02}{}.{:02}",
                parameters.profile,
                parameters.level,
                if parameters.tier == av1::Tier::High { 'H' } else { 'M' },
                parameters.bit_depth
            );
            // The optional fields are left out together when they are all their defaults.
            let fields = &parameters.optional_fields;
            if *fields == av1::OptionalFields::default() {
                return builder;
            }
            let _ = write!(
                builder,
                ".{}.{}{}{}.{:02}.{:02}.{:02}.{}",
                if fields.monochrome { 1 } else { 0 },
                if fields.subsampling.x() { 1 } else { 0 },
                if fields.subsampling.y() { 1 } else { 0 },
                fields.chroma_sample_position,
                fields.cicp.color_primaries() as u8,
                fields.cicp.transfer_characteristics() as u8,
                fields.cicp.matrix_coefficients() as u8,
                if fields.cicp.video_full_range_flag() == VideoFullRangeFlag::Full {
                    1
                } else {
                    0
                }
            );
        }
        CodecID::H264 => {
            let parameters = codec.h264_parameters().expect("the codec has parameters");
            let _ = write!(
                builder,
                "avc1.{:02x}{:02x}{:02x}",
                parameters.profile_idc, parameters.constraint_set_flags, parameters.level_idc
            );
        }
        CodecID::H265 => {
            let parameters = codec.h265_parameters().expect("the codec has parameters");
            builder.push_str("hvc1.");
            if parameters.profile_space != 0 {
                builder.push(char::from(b'A'.wrapping_add(parameters.profile_space).wrapping_sub(1)));
            }
            let _ = write!(
                builder,
                "{}.{:X}.{}{}",
                parameters.profile_idc,
                parameters.profile_compatibility_flags,
                if parameters.tier_flag { 'H' } else { 'L' },
                parameters.level_idc
            );
            // Trailing bytes of zero are left out.
            let flags = &parameters.constraint_indicator_flags;
            let mut flag_count = flags.len();
            while flag_count > 0 && flags[flag_count.wrapping_sub(1)] == 0 {
                flag_count = flag_count.wrapping_sub(1);
            }
            for flag in &flags[..flag_count] {
                let _ = write!(builder, ".{flag:X}");
            }
        }
        CodecID::AAC => {
            let parameters = codec.aac_parameters().expect("the codec has parameters");
            let _ = write!(builder, "mp4a.{:02x}", parameters.object_type_indication);
            if let Some(audio_object_type) = parameters.audio_object_type {
                let _ = write!(builder, ".{audio_object_type}");
            }
        }
        _ => {
            builder.push_str(simple_codec_string(codec.codec_id()));
        }
    }
    builder
}

pub fn parse_configuration_record(codec_id: CodecID, configuration_record: &[u8]) -> Option<ParsedCodec> {
    if configuration_record.is_empty() {
        return None;
    }

    match codec_id {
        CodecID::AV1 => av1::parse_configuration_record(configuration_record).map(ParsedCodec::from_av1),
        CodecID::H264 => h264::parse_configuration_record(configuration_record).map(ParsedCodec::from_h264),
        CodecID::H265 => h265::parse_configuration_record(configuration_record).map(ParsedCodec::from_h265),
        CodecID::VP9 => vp9::parse_configuration_record(configuration_record).map(ParsedCodec::from_vp9),
        _ => None,
    }
}

fn parse_codec_config_from_frame_data(codec_id: CodecID, coded_data: &[u8]) -> Option<ParsedCodec> {
    match codec_id {
        CodecID::VP9 => {
            let header = vp9::parse_frame_header(coded_data)?;
            Some(ParsedCodec::from_vp9(header.parameters()))
        }
        _ => None,
    }
}

// The codec that an H.264 or H.265 sequence parameter set of the base layer describes. Empty for any other NAL unit.
pub fn parsed_codec_of_sequence_parameter_set(codec_id: CodecID, nal_unit: &[u8]) -> Option<ParsedCodec> {
    match codec_id {
        CodecID::H264 => {
            let set = h264::parse_sequence_parameter_set(nal_unit)?;
            Some(ParsedCodec::from_h264(h264::Parameters {
                profile_idc: set.profile_idc,
                constraint_set_flags: set.constraint_set_flags,
                level_idc: set.level_idc,
            }))
        }
        CodecID::H265 => {
            if h265::parse_nal_unit_header(nal_unit)?.nuh_layer_id != 0 {
                return None;
            }
            let set = h265::parse_sequence_parameter_set(nal_unit)?;
            Some(ParsedCodec::from_h265(set.parameters))
        }
        _ => None,
    }
}

// The codec that the first sequence parameter set of an H.264 or H.265 frame in the format of Annex B describes.
pub fn parsed_codec_of_annex_b_frame(codec_id: CodecID, data: &[u8]) -> Option<ParsedCodec> {
    AnnexBNALUnitIterator::new(data).find_map(|nal_unit| parsed_codec_of_sequence_parameter_set(codec_id, nal_unit))
}

// Whether a frame that starts a decode sequence says enough about its codec to choose a decoder by. An H.264 or H.265
// frame without a configuration record needs a sequence parameter set.
pub fn coded_frame_describes_its_codec(coded_frame: &CodedFrame) -> bool {
    let Some(configuration) = coded_frame.new_codec_configuration() else {
        return true;
    };
    !configuration_is_annex_b(coded_frame.codec_id(), configuration)
        || parsed_codec_of_annex_b_frame(coded_frame.codec_id(), coded_frame.data()).is_some()
}

pub fn parsed_codec_for_coded_frame(coded_frame: &CodedFrame, container_codec: &ParsedCodec) -> ParsedCodec {
    let codec_id = coded_frame.codec_id();

    if let Some(frame_config) = coded_frame.new_codec_configuration() {
        if let Some(parsed_frame_config) = parse_configuration_record(codec_id, frame_config) {
            return parsed_frame_config;
        }
        if configuration_is_annex_b(codec_id, frame_config)
            && let Some(parsed_bitstream_config) = parsed_codec_of_annex_b_frame(codec_id, coded_frame.data())
        {
            return parsed_bitstream_config;
        }
    }

    if container_codec.codec_id() == codec_id && container_codec.has_parameters() {
        return *container_codec;
    }

    if let Some(parsed_bitstream_config) = parse_codec_config_from_frame_data(codec_id, coded_frame.data()) {
        return parsed_bitstream_config;
    }

    ParsedCodec::new(codec_id)
}

// Keeps only what decides whether a decoder supports a format, dropping level, tier and colour, so that formats a
// decoder handles alike share one key.
pub fn normalize_parsed_codec_for_support_keying(codec: &ParsedCodec) -> ParsedCodec {
    match codec.codec_id() {
        CodecID::VP9 => {
            let mut parameters = codec.vp9_parameters().copied().unwrap_or(vp9::Parameters {
                profile: 0,
                level: None,
                bit_depth: 8,
                color_parameters: vp9::ColorParameters::default(),
            });
            parameters.level = None;
            parameters.color_parameters.cicp = CodingIndependentCodePoints::default();
            ParsedCodec::from_vp9(parameters)
        }
        CodecID::AV1 => {
            let mut parameters = codec.av1_parameters().copied().unwrap_or(av1::Parameters {
                profile: 0,
                level: 0,
                tier: av1::Tier::Main,
                bit_depth: 8,
                optional_fields: av1::OptionalFields::default(),
            });
            parameters.level = 0;
            parameters.tier = av1::Tier::Main;
            parameters.optional_fields.cicp = CodingIndependentCodePoints::default();
            ParsedCodec::from_av1(parameters)
        }
        CodecID::H264 => {
            let mut profile = Some(h264::Profile::Main);
            if let Some(parameters) = codec.h264_parameters() {
                profile = parameters.profile();
            }
            // Decoders can only support profiles that we recognize, so the rest share one key.
            let Some(profile) = profile else {
                return ParsedCodec::from_h264(h264::Parameters::default());
            };
            ParsedCodec::from_h264(h264::canonical_parameters_for_profile(profile))
        }
        CodecID::H265 => {
            let mut profile = Some(h265::Profile::Main);
            if let Some(parameters) = codec.h265_parameters() {
                profile = parameters.profile();
            }
            let Some(profile) = profile else {
                return ParsedCodec::from_h265(h265::Parameters::default());
            };
            ParsedCodec::from_h265(h265::canonical_parameters_for_profile(profile))
        }
        _ => *codec,
    }
}

fn vp9_formats() -> Vec<ParsedCodec> {
    let mut formats = Vec::new();
    for profile in 0..=3 {
        // The profile says whether the format has a high bit depth, and whether it is 4:2:0.
        let bit_depths: &[u8] = if profile < 2 { &[8] } else { &[10, 12] };
        let subsamplings: &[Subsampling] = if profile % 2 == 0 {
            &[Subsampling::yuv420()]
        } else {
            // The last is 4:4:0, which only the bitstream can name.
            &[
                Subsampling::yuv422(),
                Subsampling::yuv444(),
                Subsampling::new(false, true),
            ]
        };
        for &bit_depth in bit_depths {
            for &subsampling in subsamplings {
                formats.push(ParsedCodec::from_vp9(vp9::Parameters {
                    profile,
                    level: None,
                    bit_depth,
                    color_parameters: vp9::ColorParameters {
                        subsampling,
                        ..Default::default()
                    },
                }));
            }
        }
    }
    formats
}

fn av1_formats() -> Vec<ParsedCodec> {
    let mut formats = Vec::new();
    for profile in 0..=2 {
        for bit_depth in [8, 10, 12] {
            for subsampling in [Subsampling::yuv420(), Subsampling::yuv422(), Subsampling::yuv444()] {
                for (monochrome, chroma_sample_position) in [(true, 0), (false, 0), (false, 1), (false, 2), (false, 3)]
                {
                    let mut parameters = av1::Parameters {
                        profile,
                        bit_depth,
                        ..Default::default()
                    };
                    parameters.optional_fields.monochrome = monochrome;
                    parameters.optional_fields.subsampling = subsampling;
                    parameters.optional_fields.chroma_sample_position = chroma_sample_position;
                    if av1::parameters_are_valid(&parameters) {
                        formats.push(ParsedCodec::from_av1(parameters));
                    }
                }
            }
        }
    }
    formats
}

// Every key that normalize_parsed_codec_for_support_keying() gives for a video format.
pub fn all_video_support_keys() -> Vec<ParsedCodec> {
    ALL_CODEC_IDS
        .into_iter()
        .filter(|codec_id| track_type_from_codec_id(*codec_id) == TrackType::Video)
        .flat_map(|codec_id| match codec_id {
            CodecID::VP9 => vp9_formats(),
            CodecID::AV1 => av1_formats(),
            // The default parameters name no profile, so they stand for the profiles that we do not recognize.
            CodecID::H264 => std::iter::once(h264::Parameters::default())
                .chain(h264::ALL_PROFILES.map(h264::canonical_parameters_for_profile))
                .map(ParsedCodec::from_h264)
                .collect(),
            CodecID::H265 => std::iter::once(h265::Parameters::default())
                .chain(h265::ALL_PROFILES.map(h265::canonical_parameters_for_profile))
                .map(ParsedCodec::from_h265)
                .collect(),
            _ => vec![ParsedCodec::new(codec_id)],
        })
        .map(|format| normalize_parsed_codec_for_support_keying(&format))
        .collect()
}

impl Encode for ParsedCodec {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.codec_id())?;
        encoder.encode(&self.has_parameters())?;
        if !self.has_parameters() {
            return Ok(());
        }

        match self.codec_id() {
            CodecID::AAC => {
                let parameters = self.aac_parameters().expect("the codec has parameters");
                encoder.encode(&parameters.object_type_indication)?;
                encoder.encode(&parameters.audio_object_type)?;
                Ok(())
            }
            CodecID::H264 => {
                let parameters = self.h264_parameters().expect("the codec has parameters");
                encoder.encode(&parameters.profile_idc)?;
                encoder.encode(&parameters.constraint_set_flags)?;
                encoder.encode(&parameters.level_idc)?;
                Ok(())
            }
            CodecID::H265 => {
                let parameters = self.h265_parameters().expect("the codec has parameters");
                for flags in &parameters.constraint_indicator_flags {
                    encoder.encode(flags)?;
                }
                encoder.encode(&parameters.profile_compatibility_flags)?;
                encoder.encode(&parameters.profile_space)?;
                encoder.encode(&parameters.profile_idc)?;
                encoder.encode(&parameters.level_idc)?;
                encoder.encode(&parameters.tier_flag)?;
                Ok(())
            }
            CodecID::AV1 => {
                let parameters = self.av1_parameters().expect("the codec has parameters");
                encoder.encode(&parameters.profile)?;
                encoder.encode(&parameters.level)?;
                encoder.encode(&parameters.tier)?;
                encoder.encode(&parameters.bit_depth)?;
                encoder.encode(&parameters.optional_fields.monochrome)?;
                encoder.encode(&parameters.optional_fields.subsampling.x())?;
                encoder.encode(&parameters.optional_fields.subsampling.y())?;
                encoder.encode(&parameters.optional_fields.chroma_sample_position)?;
                encoder.encode(&parameters.optional_fields.cicp)?;
                Ok(())
            }
            CodecID::VP9 => {
                let parameters = self.vp9_parameters().expect("the codec has parameters");
                encoder.encode(&parameters.profile)?;
                encoder.encode(&parameters.level)?;
                encoder.encode(&parameters.bit_depth)?;
                encoder.encode(&parameters.color_parameters.subsampling.x())?;
                encoder.encode(&parameters.color_parameters.subsampling.y())?;
                encoder.encode(&parameters.color_parameters.cicp)?;
                Ok(())
            }
            _ => unreachable!(),
        }
    }
}

impl Decode for ParsedCodec {
    const MIN_ENCODED_SIZE: usize = 2;

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let codec_id = decoder.decode::<CodecID>()?;
        if !decoder.decode::<bool>()? {
            return Ok(ParsedCodec::new(codec_id));
        }

        match codec_id {
            CodecID::AAC => {
                let parameters = aac::Parameters {
                    object_type_indication: decoder.decode::<u8>()?,
                    audio_object_type: decoder.decode::<Option<u32>>()?,
                };
                Ok(ParsedCodec::from_aac(parameters))
            }
            CodecID::H264 => {
                let parameters = h264::Parameters {
                    profile_idc: decoder.decode::<u8>()?,
                    constraint_set_flags: decoder.decode::<u8>()?,
                    level_idc: decoder.decode::<u8>()?,
                };
                Ok(ParsedCodec::from_h264(parameters))
            }
            CodecID::H265 => {
                let mut parameters = h265::Parameters::default();
                for flags in &mut parameters.constraint_indicator_flags {
                    *flags = decoder.decode::<u8>()?;
                }
                parameters.profile_compatibility_flags = decoder.decode::<u32>()?;
                parameters.profile_space = decoder.decode::<u8>()?;
                if parameters.profile_space > 3 {
                    return Err(DecodeError::InvalidValue("Invalid H.265 profile space"));
                }
                parameters.profile_idc = decoder.decode::<u8>()?;
                parameters.level_idc = decoder.decode::<u8>()?;
                parameters.tier_flag = decoder.decode::<bool>()?;
                Ok(ParsedCodec::from_h265(parameters))
            }
            CodecID::AV1 => {
                let mut parameters = av1::Parameters {
                    profile: decoder.decode::<u8>()?,
                    level: decoder.decode::<u8>()?,
                    tier: decoder.decode::<av1::Tier>()?,
                    bit_depth: decoder.decode::<u8>()?,
                    ..Default::default()
                };
                parameters.optional_fields.monochrome = decoder.decode::<bool>()?;
                let subsampling_x = decoder.decode::<bool>()?;
                let subsampling_y = decoder.decode::<bool>()?;
                parameters.optional_fields.subsampling = Subsampling::new(subsampling_x, subsampling_y);
                parameters.optional_fields.chroma_sample_position = decoder.decode::<u8>()?;
                parameters.optional_fields.cicp = decoder.decode::<CodingIndependentCodePoints>()?;
                Ok(ParsedCodec::from_av1(parameters))
            }
            CodecID::VP9 => {
                let mut parameters = vp9::Parameters {
                    profile: decoder.decode::<u8>()?,
                    level: decoder.decode::<Option<u8>>()?,
                    bit_depth: decoder.decode::<u8>()?,
                    ..Default::default()
                };
                let subsampling_x = decoder.decode::<bool>()?;
                let subsampling_y = decoder.decode::<bool>()?;
                parameters.color_parameters.subsampling = Subsampling::new(subsampling_x, subsampling_y);
                parameters.color_parameters.cicp = decoder.decode::<CodingIndependentCodePoints>()?;
                Ok(ParsedCodec::from_vp9(parameters))
            }
            _ => Err(DecodeError::InvalidValue("Codec parameters for a codec that has none")),
        }
    }
}

#[cfg(test)]
mod tests;

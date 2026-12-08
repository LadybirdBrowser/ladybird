/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2021, Hunter Salyer <thefalsehonesty@gmail.com>
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::aac;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::color::color_metadata::{ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::insertion_ordered_map::InsertionOrderedMap;
use crate::track::{self, Track, VideoData};
use crate::track_type;
use ak::math::clamp_to;
use ak::time::Duration;
use libipc_rust::wire::{Utf8String, Utf16String};

#[derive(Clone, Debug, Default)]
pub struct EBMLHeader {
    pub doc_type: Utf8String,
    pub doc_type_version: u32,
}

#[derive(Clone, Debug)]
pub struct SegmentInformation {
    timestamp_scale: u64,
    muxing_app: Utf8String,
    writing_app: Utf8String,
    duration_unscaled: Option<f64>,
}

impl Default for SegmentInformation {
    fn default() -> Self {
        Self {
            timestamp_scale: 1_000_000,
            muxing_app: Utf8String::default(),
            writing_app: Utf8String::default(),
            duration_unscaled: None,
        }
    }
}

impl SegmentInformation {
    pub fn timestamp_scale(&self) -> u64 {
        self.timestamp_scale
    }
    pub fn set_timestamp_scale(&mut self, timestamp_scale: u64) {
        self.timestamp_scale = timestamp_scale;
    }
    pub fn muxing_app(&self) -> &Utf8String {
        &self.muxing_app
    }
    pub fn set_muxing_app(&mut self, muxing_app: Utf8String) {
        self.muxing_app = muxing_app;
    }
    pub fn writing_app(&self) -> &Utf8String {
        &self.writing_app
    }
    pub fn set_writing_app(&mut self, writing_app: Utf8String) {
        self.writing_app = writing_app;
    }
    pub fn duration_unscaled(&self) -> Option<f64> {
        self.duration_unscaled
    }
    pub fn set_duration_unscaled(&mut self, duration: f64) {
        self.duration_unscaled = Some(duration);
    }
    pub fn duration(&self) -> Option<Duration> {
        let duration_unscaled = self.duration_unscaled()?;
        let nanoseconds = self.timestamp_scale() as f64 * duration_unscaled;
        if nanoseconds.is_nan() {
            return None;
        }
        Some(Duration::from_nanoseconds(clamp_to::<i64, _>(nanoseconds.trunc())))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum TrackType {
    Invalid = 0,
    Video = 1,
    Audio = 2,
    Complex = 3,
    Logo = 16,
    Subtitle = 17,
    Buttons = 18,
    Control = 32,
    Metadata = 33,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorRange(u8);

#[allow(non_upper_case_globals)]
impl ColorRange {
    pub const Unspecified: Self = Self(0);
    pub const Broadcast: Self = Self(1);
    pub const Full: Self = Self(2);
    pub const UseCICP: Self = Self(3); // defined by MatrixCoefficients / TransferCharacteristics

    pub const fn from_underlying(value: u8) -> Self {
        Self(value)
    }

    pub const fn to_underlying(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorFormat {
    pub color_primaries: ColorPrimaries,
    pub transfer_characteristics: TransferCharacteristics,
    pub matrix_coefficients: MatrixCoefficients,
    pub bits_per_channel: u64,
    pub range: ColorRange,
    pub mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    pub content_light_level_information: Option<ContentLightLevelInformation>,
}

impl Default for ColorFormat {
    fn default() -> Self {
        Self {
            color_primaries: ColorPrimaries::Unspecified,
            transfer_characteristics: TransferCharacteristics::Unspecified,
            matrix_coefficients: MatrixCoefficients::Unspecified,
            bits_per_channel: 0,
            range: ColorRange::Unspecified,
            mastering_display_color_volume: None,
            content_light_level_information: None,
        }
    }
}

impl ColorFormat {
    pub fn to_cicp(&self) -> CodingIndependentCodePoints {
        let video_full_range_flag = match self.range {
            ColorRange::Full => VideoFullRangeFlag::Full,
            ColorRange::Broadcast => VideoFullRangeFlag::Studio,
            // FIXME: Figure out what UseCICP should do here. Matroska specification did not
            //        seem to explain in the 'colour' section. When this is fixed, change
            //        replace_code_points_if_specified to match.
            _ => VideoFullRangeFlag::Unspecified,
        };

        CodingIndependentCodePoints::new(
            self.color_primaries,
            self.transfer_characteristics,
            self.matrix_coefficients,
            video_full_range_flag,
        )
    }

    pub fn to_color_metadata(&self) -> ColorMetadata {
        ColorMetadata {
            cicp: self.to_cicp(),
            mastering_display_color_volume: self.mastering_display_color_volume,
            content_light_level_information: self.content_light_level_information,
            maximum_scene_luminance: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoTrack {
    pub pixel_width: u64,
    pub pixel_height: u64,
    // AlphaMode. Whether blocks hold alpha is answered by track_has_alpha_in_block_additions().
    pub says_block_additions_hold_alpha: bool,

    pub color_format: ColorFormat,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioTrack {
    pub channels: u64,
    pub sampling_frequency: f64,
    pub output_sampling_frequency: Option<f64>,
    pub bit_depth: u64,
}

impl Default for AudioTrack {
    fn default() -> Self {
        Self {
            channels: 1,
            sampling_frequency: 8000.0,
            output_sampling_frequency: None,
            bit_depth: 0,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TrackEntry {
    track_number: u64,
    track_uid: u64,
    track_type: TrackType,
    name: Utf8String,
    language: Utf8String,
    language_bcp_47: Option<Utf8String>,
    codec_id: Utf8String,
    codec_private_data: Box<[u8]>,
    parsed_codec: Option<ParsedCodec>,
    timestamp_scale: f64,
    codec_delay: u64,
    seek_pre_roll: u64,
    timestamp_offset: i64,
    default_duration: u64,
    flag_default: bool,
    video_track: Option<VideoTrack>,
    audio_track: Option<AudioTrack>,
}

impl Default for TrackEntry {
    fn default() -> Self {
        Self {
            track_number: 0,
            track_uid: 0,
            track_type: TrackType::Invalid,
            name: Utf8String::default(),
            language: Utf8String::from("eng"),
            language_bcp_47: None,
            codec_id: Utf8String::default(),
            codec_private_data: Box::default(),
            parsed_codec: None,
            timestamp_scale: 1.0,
            codec_delay: 0,
            seek_pre_roll: 0,
            timestamp_offset: 0,
            default_duration: 0,
            flag_default: true,
            video_track: None,
            audio_track: None,
        }
    }
}

impl TrackEntry {
    pub fn track_type_from_element_value(value: u64) -> TrackType {
        match value {
            1 => TrackType::Video,
            2 => TrackType::Audio,
            3 => TrackType::Complex,
            16 => TrackType::Logo,
            17 => TrackType::Subtitle,
            18 => TrackType::Buttons,
            32 => TrackType::Control,
            33 => TrackType::Metadata,
            _ => TrackType::Invalid,
        }
    }

    pub fn track_number(&self) -> u64 {
        self.track_number
    }
    pub fn set_track_number(&mut self, track_number: u64) {
        self.track_number = track_number;
    }
    pub fn track_uid(&self) -> u64 {
        self.track_uid
    }
    pub fn set_track_uid(&mut self, track_uid: u64) {
        self.track_uid = track_uid;
    }
    pub fn track_type(&self) -> TrackType {
        self.track_type
    }
    pub fn set_track_type(&mut self, track_type: TrackType) {
        self.track_type = track_type;
    }
    pub fn name(&self) -> &Utf8String {
        &self.name
    }
    pub fn set_name(&mut self, name: Utf8String) {
        self.name = name;
    }
    pub fn language(&self) -> &Utf8String {
        &self.language
    }
    pub fn set_language(&mut self, language: Utf8String) {
        self.language = language;
    }
    pub fn language_bcp_47(&self) -> Option<&Utf8String> {
        self.language_bcp_47.as_ref()
    }
    pub fn set_language_bcp_47(&mut self, language_bcp_47: Utf8String) {
        self.language_bcp_47 = Some(language_bcp_47);
    }
    pub fn codec_id(&self) -> &Utf8String {
        &self.codec_id
    }
    pub fn set_codec_id(&mut self, codec_id: Utf8String) {
        self.codec_id = codec_id;
    }
    pub fn codec_private_data(&self) -> &[u8] {
        &self.codec_private_data
    }
    pub fn set_codec_private_data(&mut self, codec_private_data: Box<[u8]>) {
        self.codec_private_data = codec_private_data;
    }
    pub fn parsed_codec(&self) -> Option<&ParsedCodec> {
        self.parsed_codec.as_ref()
    }
    pub fn set_parsed_codec(&mut self, parsed_codec: ParsedCodec) {
        self.parsed_codec = Some(parsed_codec);
    }
    pub fn timestamp_scale(&self) -> f64 {
        self.timestamp_scale
    }
    pub fn set_timestamp_scale(&mut self, timestamp_scale: f64) {
        self.timestamp_scale = timestamp_scale;
    }
    pub fn codec_delay(&self) -> u64 {
        self.codec_delay
    }
    pub fn set_codec_delay(&mut self, codec_delay: u64) {
        self.codec_delay = codec_delay;
    }
    pub fn seek_pre_roll(&self) -> u64 {
        self.seek_pre_roll
    }
    pub fn set_seek_pre_roll(&mut self, seek_pre_roll: u64) {
        self.seek_pre_roll = seek_pre_roll;
    }
    pub fn timestamp_offset(&self) -> i64 {
        self.timestamp_offset
    }
    pub fn set_timestamp_offset(&mut self, timestamp_offset: i64) {
        self.timestamp_offset = timestamp_offset;
    }
    pub fn default_duration(&self) -> u64 {
        self.default_duration
    }
    pub fn set_default_duration(&mut self, default_duration: u64) {
        self.default_duration = default_duration;
    }
    pub fn video_track(&self) -> Option<VideoTrack> {
        self.video_track
    }
    pub fn set_video_track(&mut self, video_track: VideoTrack) {
        self.video_track = Some(video_track);
    }
    pub fn flag_default(&self) -> bool {
        self.flag_default
    }
    pub fn set_flag_default(&mut self, flag_default: bool) {
        self.flag_default = flag_default;
    }
    pub fn audio_track(&self) -> Option<AudioTrack> {
        self.audio_track
    }
    pub fn set_audio_track(&mut self, audio_track: AudioTrack) {
        self.audio_track = Some(audio_track);
    }
}

pub fn track_type_from_matroska_track_type(r#type: TrackType) -> track_type::TrackType {
    match r#type {
        TrackType::Video => track_type::TrackType::Video,
        TrackType::Audio => track_type::TrackType::Audio,
        TrackType::Subtitle | TrackType::Metadata => track_type::TrackType::Subtitles,
        TrackType::Invalid | TrackType::Complex | TrackType::Logo | TrackType::Buttons | TrackType::Control => {
            track_type::TrackType::Unknown
        }
    }
}

pub struct AACCodecIdentifier {
    pub codec_id: &'static str,
    pub audio_object_type: u32,
    pub spectral_band_replication: bool,
}

// https://www.matroska.org/technical/codec_specs.html
// These identifiers name the profile in place of the CodecPrivate that supersedes them. A_AAC itself is defined to
// carry an AudioSpecificConfig, so its profile only matters when a file leaves that out, and Low Complexity is the
// only one its name could stand for.
pub const AAC_CODEC_IDENTIFIERS: [AACCodecIdentifier; 10] = [
    AACCodecIdentifier {
        codec_id: "A_AAC",
        audio_object_type: aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG2/LC",
        audio_object_type: aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG2/LC/SBR",
        audio_object_type: aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        spectral_band_replication: true,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG2/MAIN",
        audio_object_type: aac::MAIN_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG2/SSR",
        audio_object_type: aac::SCALABLE_SAMPLING_RATE_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG4/LC",
        audio_object_type: aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG4/LC/SBR",
        audio_object_type: aac::LOW_COMPLEXITY_AUDIO_OBJECT_TYPE,
        spectral_band_replication: true,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG4/LTP",
        audio_object_type: aac::LONG_TERM_PREDICTION_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG4/MAIN",
        audio_object_type: aac::MAIN_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
    AACCodecIdentifier {
        codec_id: "A_AAC/MPEG4/SSR",
        audio_object_type: aac::SCALABLE_SAMPLING_RATE_AUDIO_OBJECT_TYPE,
        spectral_band_replication: false,
    },
];

pub fn aac_codec_identifier(codec_id: &[u8]) -> Option<&'static AACCodecIdentifier> {
    AAC_CODEC_IDENTIFIERS
        .iter()
        .find(|candidate| candidate.codec_id.as_bytes() == codec_id)
}

pub fn codec_id_from_matroska_track_entry(track: &TrackEntry) -> CodecID {
    let codec_id = track.codec_id().as_bytes();
    if codec_id == b"V_VP8" {
        return CodecID::VP8;
    }
    if codec_id == b"V_VP9" {
        return CodecID::VP9;
    }
    if codec_id == b"V_MPEG4/ISO/AVC" {
        return CodecID::H264;
    }
    if codec_id == b"V_MPEGH/ISO/HEVC" {
        return CodecID::H265;
    }
    if codec_id == b"A_MPEG/L3" {
        return CodecID::MP3;
    }
    if aac_codec_identifier(codec_id).is_some() {
        return CodecID::AAC;
    }
    if codec_id == b"V_AV1" {
        return CodecID::AV1;
    }
    if codec_id == b"V_THEORA" {
        return CodecID::Theora;
    }
    if codec_id == b"A_VORBIS" {
        return CodecID::Vorbis;
    }
    if codec_id == b"A_OPUS" {
        return CodecID::Opus;
    }
    if codec_id == b"A_FLAC" {
        return CodecID::FLAC;
    }

    let Some(audio_track) = track.audio_track() else {
        return CodecID::Unknown;
    };

    let bit_depth = audio_track.bit_depth;
    if codec_id == b"A_PCM/FLOAT/IEEE" {
        return if bit_depth == 32 {
            CodecID::F32LE
        } else {
            CodecID::Unknown
        };
    }

    if codec_id == b"A_PCM/INT/BIG" {
        return if bit_depth == 8 { CodecID::U8 } else { CodecID::Unknown };
    }

    if codec_id == b"A_PCM/INT/LIT" {
        return match bit_depth {
            8 => CodecID::U8,
            16 => CodecID::S16LE,
            24 => CodecID::S24LE,
            32 => CodecID::S32LE,
            _ => CodecID::Unknown,
        };
    }

    CodecID::Unknown
}

// https://www.matroska.org/technical/codec_specs.html
pub fn track_has_alpha_in_block_additions(track: &TrackEntry) -> bool {
    let video_track = track.video_track();
    if video_track.is_none_or(|video_track| !video_track.says_block_additions_hold_alpha) {
        return false;
    }
    matches!(codec_id_from_matroska_track_entry(track), CodecID::VP8 | CodecID::VP9)
}

pub fn utf16_string_from_utf8(string: &Utf8String) -> Utf16String {
    let mut code_units = Vec::new();
    let mut bytes = string.as_bytes();
    loop {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                code_units.extend(valid.encode_utf16());
                break;
            }
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                code_units.extend(std::str::from_utf8(valid).unwrap().encode_utf16());
                let [first, second, third, rest @ ..] = rest else {
                    unreachable!();
                };
                code_units.push(
                    (u16::from(*first & 0x0F) << 12) | (u16::from(*second & 0x3F) << 6) | u16::from(*third & 0x3F),
                );
                bytes = rest;
            }
        }
    }
    Utf16String(code_units)
}

pub fn track_from_track_entry(track_entry: &TrackEntry, is_first_of_type: bool) -> Track {
    // https://dev.w3.org/html5/html-sourcing-inband-tracks/#webm
    let kind = (|| {
        if matches!(track_entry.track_type(), TrackType::Subtitle | TrackType::Metadata) {
            let codec_id = track_entry.codec_id().as_bytes();
            // "captions": TrackType is "0x11" and CodecId is "D_WEBVTT/captions"
            if codec_id == b"D_WEBVTT/captions" {
                return track::Kind::Captions;
            }
            // "subtitles": TrackType is "0x11" and CodecId is "D_WEBVTT/subtitles"
            if codec_id == b"D_WEBVTT/subtitles" {
                return track::Kind::Subtitles;
            }
            // "descriptions": TrackType is "0x11" and CodecId is "D_WEBVTT/descriptions"
            if codec_id == b"D_WEBVTT/descriptions" {
                return track::Kind::Descriptions;
            }
            // "metadata": otherwise
            if codec_id.starts_with(b"D_WEBVTT/") {
                return track::Kind::Metadata;
            }

            // The Matroska container format, which is the basis for WebM, has specifications for other text tracks, in
            // particular SRT, SSA/ASS, and VOBSUB. The described attribute mappings can be applied to these, too,
            // except that the kind field will always be "subtitles".
            return track::Kind::Subtitles;
        }
        // "main": the FlagDefault element is set on the track
        if track_entry.flag_default() {
            return track::Kind::Main;
        }
        // "translation": not first audio (video) track
        if !is_first_of_type {
            return track::Kind::Translation;
        }
        // "": otherwise
        track::Kind::None
    })();

    let name = utf16_string_from_utf8(track_entry.name());
    let language = (|| {
        // LanguageBCP47 - The language of the track, in the BCP47 form; see basics on language codes. If this Element
        // is used, then any Language Elements used in the same TrackEntry MUST be ignored.
        if let Some(language_bcp_47) = track_entry.language_bcp_47() {
            return utf16_string_from_utf8(language_bcp_47);
        }
        utf16_string_from_utf8(track_entry.language())
    })();
    let mut track = Track::new(
        track_type_from_matroska_track_type(track_entry.track_type()),
        track_entry.track_number() as usize,
        kind,
        name,
        language,
    );
    track.set_parsed_codec(
        track_entry
            .parsed_codec()
            .cloned()
            .unwrap_or_else(|| ParsedCodec::new(codec_id_from_matroska_track_entry(track_entry))),
    );

    if track.r#type() == track_type::TrackType::Video
        && let Some(video_track) = track_entry.video_track()
    {
        let mut color_metadata = ColorMetadata::default();
        if let Some(parsed_codec) = track_entry.parsed_codec() {
            color_metadata.cicp = parsed_codec.color_information().unwrap_or_default();
        }
        color_metadata.adopt_specified_values(&video_track.color_format.to_color_metadata());

        track.set_video_data(VideoData {
            pixel_width: video_track.pixel_width,
            pixel_height: video_track.pixel_height,
            color_metadata,
        });
    }

    track
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Lacing {
    None = 0b00,
    XIPH = 0b01,
    FixedSize = 0b10,
    EBML = 0b11,
}

impl Lacing {
    pub fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0b00 => Lacing::None,
            0b01 => Lacing::XIPH,
            0b10 => Lacing::FixedSize,
            _ => Lacing::EBML,
        }
    }
}

// The BlockAdditional of BlockAddID 1, which is alpha only where track_has_alpha_in_block_additions() is true.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DataExtent {
    pub position: usize,
    pub size: usize,
}

#[derive(Clone, Debug)]
pub struct Block {
    track_number: u64,
    timestamp: Option<Duration>,
    duration: Option<Duration>,
    only_keyframes: bool,
    invisible: bool,
    lacing: Lacing,
    discardable: bool,
    maximum_scene_luminance: Option<f32>,
    data_position: usize,
    data_size: usize,
    alpha_extent: Option<DataExtent>,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            track_number: 0,
            timestamp: None,
            duration: None,
            only_keyframes: false,
            invisible: false,
            lacing: Lacing::None,
            discardable: true,
            maximum_scene_luminance: None,
            data_position: 0,
            data_size: 0,
            alpha_extent: None,
        }
    }
}

impl Block {
    pub fn track_number(&self) -> u64 {
        self.track_number
    }
    pub fn set_track_number(&mut self, track_number: u64) {
        self.track_number = track_number;
    }
    pub fn timestamp(&self) -> Option<Duration> {
        self.timestamp
    }
    pub fn set_timestamp(&mut self, timestamp: Duration) {
        self.timestamp = Some(timestamp);
    }
    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }
    pub fn set_duration(&mut self, duration: Duration) {
        self.duration = Some(duration);
    }
    pub fn only_keyframes(&self) -> bool {
        self.only_keyframes
    }
    pub fn set_only_keyframes(&mut self, only_keyframes: bool) {
        self.only_keyframes = only_keyframes;
    }
    pub fn invisible(&self) -> bool {
        self.invisible
    }
    pub fn set_invisible(&mut self, invisible: bool) {
        self.invisible = invisible;
    }
    pub fn lacing(&self) -> Lacing {
        self.lacing
    }
    pub fn set_lacing(&mut self, lacing: Lacing) {
        self.lacing = lacing;
    }
    pub fn discardable(&self) -> bool {
        self.discardable
    }
    pub fn set_discardable(&mut self, discardable: bool) {
        self.discardable = discardable;
    }
    // The brightest light in the scene in cd/m², from HDR10+ carried alongside the block.
    pub fn maximum_scene_luminance(&self) -> Option<f32> {
        self.maximum_scene_luminance
    }
    pub fn set_maximum_scene_luminance(&mut self, luminance: Option<f32>) {
        self.maximum_scene_luminance = luminance;
    }
    pub fn data_position(&self) -> usize {
        self.data_position
    }
    pub fn data_size(&self) -> usize {
        self.data_size
    }
    pub fn set_data(&mut self, position: usize, size: usize) {
        self.data_position = position;
        self.data_size = size;
    }
    pub fn alpha_extent(&self) -> Option<DataExtent> {
        self.alpha_extent
    }
    pub fn set_alpha_extent(&mut self, extent: Option<DataExtent>) {
        self.alpha_extent = extent;
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Cluster {
    timestamp: Duration,
}

impl Default for Cluster {
    fn default() -> Self {
        Self {
            timestamp: Duration::zero(),
        }
    }
}

impl Cluster {
    pub fn timestamp(&self) -> Duration {
        self.timestamp
    }
    pub fn set_timestamp(&mut self, timestamp: Duration) {
        self.timestamp = timestamp;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CueTrackPosition {
    track_number: u64,
    cluster_position: usize,
    block_offset: usize,
}

impl CueTrackPosition {
    pub fn track_number(&self) -> u64 {
        self.track_number
    }
    pub fn set_track_number(&mut self, track_number: u64) {
        self.track_number = track_number;
    }
    pub fn cluster_position(&self) -> usize {
        self.cluster_position
    }
    pub fn set_cluster_position(&mut self, cluster_position: usize) {
        self.cluster_position = cluster_position;
    }
    pub fn block_offset(&self) -> usize {
        self.block_offset
    }
    pub fn set_block_offset(&mut self, block_offset: usize) {
        self.block_offset = block_offset;
    }
}

#[derive(Clone, Debug)]
pub struct CuePoint {
    timestamp: Duration,
    track_positions: InsertionOrderedMap<u64, CueTrackPosition>,
}

impl Default for CuePoint {
    fn default() -> Self {
        Self {
            timestamp: Duration::min(),
            track_positions: InsertionOrderedMap::default(),
        }
    }
}

impl CuePoint {
    pub fn timestamp(&self) -> Duration {
        self.timestamp
    }
    pub fn set_timestamp(&mut self, timestamp: Duration) {
        self.timestamp = timestamp;
    }
    pub fn track_positions(&self) -> &InsertionOrderedMap<u64, CueTrackPosition> {
        &self.track_positions
    }
    pub fn track_positions_mut(&mut self) -> &mut InsertionOrderedMap<u64, CueTrackPosition> {
        &mut self.track_positions
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::color::coding_independent_code_points::CodingIndependentCodePoints;
use crate::color::color_metadata::{ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::containers::isobmff::box_types::FourCC;
use crate::insertion_ordered_map::InsertionOrderedMap;
use crate::track::{AudioData, Kind, Track, VideoData};
use crate::track_type::TrackType;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::Utf16String;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoxHeader {
    pub r#type: FourCC,
    pub position: usize,
    pub content_position: usize,
    // Empty when the box's size field was zero, meaning that it extends to the end of the stream.
    pub content_size: Option<usize>,
}

impl BoxHeader {
    pub fn end_position(&self) -> Option<usize> {
        let content_size = self.content_size?;
        Some(self.content_position.wrapping_add(content_size))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FullBoxHeader {
    pub version: u8,
    pub flags: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileType {
    pub major_brand: FourCC,
    pub minor_version: u32,
    pub compatible_brands: Vec<FourCC>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum HandlerType {
    #[default]
    Unknown,
    Video,
    Audio,
    Text,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VideoSampleData {
    pub width: u16,
    pub height: u16,
    pub cicp: Option<CodingIndependentCodePoints>,
    pub mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    pub content_light_level_information: Option<ContentLightLevelInformation>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioSampleData {
    pub channel_count: u16,
    pub bits_per_sample: u16,
    pub sample_rate: u32,
}

#[derive(Debug)]
pub struct SampleEntry {
    pub format: FourCC,
    pub codec_id: CodecID,
    pub codec_initialization_data: Box<[u8]>,
    pub parsed_codec: Option<ParsedCodec>,
    pub video: Option<VideoSampleData>,
    pub audio: Option<AudioSampleData>,
}

impl Default for SampleEntry {
    fn default() -> Self {
        Self {
            format: FourCC::default(),
            codec_id: CodecID::Unknown,
            codec_initialization_data: Box::default(),
            parsed_codec: None,
            video: None,
            audio: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackFragmentSampleDefaults {
    pub sample_description_index: u32,
    pub sample_duration: u32,
    pub sample_size: u32,
    pub sample_flags: u32,
}

impl Default for TrackFragmentSampleDefaults {
    fn default() -> Self {
        Self {
            sample_description_index: 1,
            sample_duration: 0,
            sample_size: 0,
            sample_flags: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeToSampleEntry {
    pub sample_count: u32,
    pub sample_delta: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompositionOffsetEntry {
    pub sample_count: u32,
    pub sample_offset: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleToChunkEntry {
    pub first_chunk: u32,
    pub samples_per_chunk: u32,
    pub sample_description_index: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SampleSizes {
    pub sample_count: u32,
    pub default_size: u32,
    // Empty when default_size is nonzero.
    pub sizes: Vec<u32>,
}

impl SampleSizes {
    pub fn size_of_sample(&self, index: u32) -> u32 {
        if self.default_size != 0 {
            self.default_size
        } else {
            self.sizes[index as usize]
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleToGroupEntry {
    pub sample_count: u32,
    pub group_description_index: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SampleTables {
    pub time_to_sample: Option<Vec<TimeToSampleEntry>>,
    pub composition_offsets: Option<Vec<CompositionOffsetEntry>>,
    pub sample_to_chunk: Option<Vec<SampleToChunkEntry>>,
    pub sample_sizes: Option<SampleSizes>,
    pub chunk_offsets: Option<Vec<u64>>,
    pub sync_samples: Option<Vec<u32>>,
    pub roll_distances: Option<Vec<i16>>,
    pub roll_groups: Option<Vec<SampleToGroupEntry>>,
}

#[derive(Debug)]
pub struct TrackEntry {
    pub track_id: u32,
    pub is_enabled: bool,
    pub handler_type: HandlerType,
    pub handler_name: String,
    pub language: String,
    pub timescale: u32,
    pub duration: Option<u64>,
    pub edit_duration_in_movie_units: Option<u64>,
    pub composition_to_presentation_offset: i64,
    pub sample_entries: Vec<SampleEntry>,
    pub fragment_defaults: TrackFragmentSampleDefaults,
    pub sample_table_entry_count: u64,
    pub sample_tables: Arc<SampleTables>,
}

impl Default for TrackEntry {
    fn default() -> Self {
        Self {
            track_id: 0,
            is_enabled: true,
            handler_type: HandlerType::Unknown,
            handler_name: String::new(),
            language: String::from("und"),
            timescale: 1,
            duration: None,
            edit_duration_in_movie_units: None,
            composition_to_presentation_offset: 0,
            sample_entries: Vec::new(),
            fragment_defaults: TrackFragmentSampleDefaults::default(),
            sample_table_entry_count: 0,
            sample_tables: Arc::new(SampleTables::default()),
        }
    }
}

impl TrackEntry {
    pub fn audio_edit_end(&self, movie_timescale: u32) -> Option<Duration> {
        if self.handler_type != HandlerType::Audio {
            return None;
        }
        Some(Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(self.edit_duration_in_movie_units?),
            1,
            movie_timescale,
        ))
    }

    pub fn sample_entry_for_description_index(&self, sample_description_index: u32) -> Option<&SampleEntry> {
        if sample_description_index == 0 {
            return None;
        }
        self.sample_entries
            .get(sample_description_index.wrapping_sub(1) as usize)
    }

    pub fn default_sample_entry(&self) -> Option<&SampleEntry> {
        self.sample_entry_for_description_index(self.fragment_defaults.sample_description_index)
    }
}

pub type TrackEntries = InsertionOrderedMap<u32, Arc<TrackEntry>>;

#[derive(Clone, Debug)]
pub struct Movie {
    pub timescale: u32,
    pub duration: Option<u64>,
    pub has_movie_extends_box: bool,
    pub tracks: TrackEntries,
}

impl Default for Movie {
    fn default() -> Self {
        Self {
            timescale: 1,
            duration: None,
            has_movie_extends_box: false,
            tracks: TrackEntries::default(),
        }
    }
}

impl Movie {
    pub fn duration_as_time(&self) -> Option<Duration> {
        let duration = self.duration?;
        Some(Duration::from_time_units(
            ak::math::clamp_to::<i64, _>(duration),
            1,
            self.timescale,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackFragmentContext {
    pub timescale: u32,
    pub composition_to_presentation_offset: i64,
    pub sample_description_count: usize,
    pub sample_defaults: TrackFragmentSampleDefaults,
    pub next_decode_time: i64,
}

impl Default for TrackFragmentContext {
    fn default() -> Self {
        Self {
            timescale: 1,
            composition_to_presentation_offset: 0,
            sample_description_count: 0,
            sample_defaults: TrackFragmentSampleDefaults::default(),
            next_decode_time: 0,
        }
    }
}

pub type TrackFragmentContexts = HashMap<u32, TrackFragmentContext>;

pub const SAMPLE_IS_NON_SYNC_SAMPLE: u32 = 0x00010000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackRun {
    pub track_id: u32,
    pub timescale: u32,
    pub composition_to_presentation_offset: i64,
    pub defaults: TrackFragmentSampleDefaults,

    pub sample_count: u32,
    pub data_position: usize,
    pub total_data_size: usize,
    pub first_decode_time: i64,
    pub first_sample_flags: Option<u32>,

    // Each table is populated only when the Track Run Box declares that field, so its size is bounded by the box.
    pub sample_durations: Vec<u32>,
    pub sample_sizes: Vec<u32>,
    pub sample_flags: Vec<u32>,
    pub sample_composition_time_offsets: Vec<i64>,
}

impl Default for TrackRun {
    fn default() -> Self {
        Self {
            track_id: 0,
            timescale: 1,
            composition_to_presentation_offset: 0,
            defaults: TrackFragmentSampleDefaults::default(),
            sample_count: 0,
            data_position: 0,
            total_data_size: 0,
            first_decode_time: 0,
            first_sample_flags: None,
            sample_durations: Vec::new(),
            sample_sizes: Vec::new(),
            sample_flags: Vec::new(),
            sample_composition_time_offsets: Vec::new(),
        }
    }
}

impl TrackRun {
    pub fn data_end(&self) -> usize {
        self.data_position.wrapping_add(self.total_data_size)
    }

    pub fn end_decode_time(&self) -> i64 {
        if self.sample_durations.is_empty() {
            return self.first_decode_time.saturating_add(ak::math::clamp_to::<i64, _>(
                u64::from(self.sample_count).wrapping_mul(u64::from(self.defaults.sample_duration)),
            ));
        }
        let mut end = self.first_decode_time;
        for duration in &self.sample_durations {
            end = end.saturating_add(i64::from(*duration));
        }
        end
    }

    pub fn duration_of_sample(&self, index: u32) -> u32 {
        if self.sample_durations.is_empty() {
            self.defaults.sample_duration
        } else {
            self.sample_durations[index as usize]
        }
    }

    pub fn size_of_sample(&self, index: u32) -> u32 {
        if self.sample_sizes.is_empty() {
            self.defaults.sample_size
        } else {
            self.sample_sizes[index as usize]
        }
    }

    pub fn flags_of_sample(&self, index: u32) -> u32 {
        if !self.sample_flags.is_empty() {
            return self.sample_flags[index as usize];
        }
        if index == 0
            && let Some(first_sample_flags) = self.first_sample_flags
        {
            return first_sample_flags;
        }
        self.defaults.sample_flags
    }

    pub fn composition_time_offset_of_sample(&self, index: u32) -> i64 {
        if self.sample_composition_time_offsets.is_empty() {
            0
        } else {
            self.sample_composition_time_offsets[index as usize]
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovieFragment {
    pub sequence_number: u32,
    pub track_fragment_count: usize,
    pub uses_movie_fragment_relative_addressing: bool,
    pub all_track_fragments_have_decode_times: bool,
    pub track_runs: Vec<TrackRun>,
}

impl Default for MovieFragment {
    fn default() -> Self {
        Self {
            sequence_number: 0,
            track_fragment_count: 0,
            uses_movie_fragment_relative_addressing: false,
            all_track_fragments_have_decode_times: true,
            track_runs: Vec::new(),
        }
    }
}

impl MovieFragment {
    pub fn total_sample_count(&self) -> usize {
        let mut total: usize = 0;
        for run in &self.track_runs {
            total = total.wrapping_add(run.sample_count as usize);
        }
        total
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MovieFragmentAddressing {
    pub movie_fragment_position: usize,
    pub track_fragment_count: usize,
    pub previous_track_fragment_data_end: usize,
    pub all_first_track_runs_have_data_offsets: bool,
    pub all_track_fragments_default_base_is_movie_fragment: bool,
    pub any_track_fragment_has_base_data_offset: bool,
}

impl Default for MovieFragmentAddressing {
    fn default() -> Self {
        Self {
            movie_fragment_position: 0,
            track_fragment_count: 0,
            previous_track_fragment_data_end: 0,
            all_first_track_runs_have_data_offsets: true,
            all_track_fragments_default_base_is_movie_fragment: true,
            any_track_fragment_has_base_data_offset: false,
        }
    }
}

pub fn track_type_from_handler_type(handler_type: HandlerType) -> TrackType {
    match handler_type {
        HandlerType::Video => return TrackType::Video,
        HandlerType::Audio => return TrackType::Audio,
        HandlerType::Text => return TrackType::Subtitles,
        HandlerType::Unknown => {}
    }
    TrackType::Unknown
}

pub fn channel_map_from_channel_count(channel_count: u16) -> ChannelMap {
    ChannelMap::default_for_channel_count(usize::from(channel_count)).unwrap_or(ChannelMap::invalid())
}

pub fn track_from_track_entry(track_entry: &TrackEntry, is_first_of_type: bool) -> Track {
    // https://dev.w3.org/html5/html-sourcing-inband-tracks/#mpeg4
    let kind = (|| {
        if track_entry.handler_type == HandlerType::Text {
            // FIXME: Source "captions" and "subtitles" from the sample entry's format and its WebVTT or TTML
            //        metadata.
            // "metadata": otherwise
            return Kind::Metadata;
        }
        // "main": first audio (video) track
        if is_first_of_type {
            return Kind::Main;
        }
        // "translation": not first audio (video) track
        Kind::Translation
    })();

    // label - Content of the name field in the HandlerBox.
    let label = Utf16String::from(track_entry.handler_name.as_str());
    // language - Content of the language field in the MediaHeaderBox.
    let language = Utf16String::from(track_entry.language.as_str());
    let mut track = Track::new(
        track_type_from_handler_type(track_entry.handler_type),
        track_entry.track_id as usize,
        kind,
        label,
        language,
    );

    let Some(sample_entry) = track_entry.default_sample_entry() else {
        return track;
    };

    track.set_parsed_codec(
        sample_entry
            .parsed_codec
            .unwrap_or(ParsedCodec::new(sample_entry.codec_id)),
    );

    if track.r#type() == TrackType::Video
        && let Some(video) = &sample_entry.video
    {
        track.set_video_data(VideoData {
            pixel_width: u64::from(video.width),
            pixel_height: u64::from(video.height),
            color_metadata: ColorMetadata {
                cicp: video.cicp.unwrap_or_default(),
                mastering_display_color_volume: video.mastering_display_color_volume,
                content_light_level_information: video.content_light_level_information,
                maximum_scene_luminance: None,
            },
        });
    } else if track.r#type() == TrackType::Audio
        && let Some(audio) = &sample_entry.audio
    {
        track.set_audio_data(AudioData {
            sample_specification: SampleSpecification::new(
                audio.sample_rate,
                channel_map_from_channel_count(audio.channel_count),
            ),
        });
    }

    track
}

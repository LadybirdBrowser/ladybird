/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codecs::nal_unit::{FrameNALUnitIterator, NALUnitFraming};
use crate::codecs::{av1, h264, h265};
use crate::coded_frame::CodedFrame;
use crate::color::color_metadata::{ColorMetadata, ContentLightLevelInformation, MasteringDisplayColorVolume};
use crate::gfx::AlphaType;

#[derive(Default)]
struct BitstreamHighDynamicRangeMetadata {
    mastering_display_color_volume: Option<MasteringDisplayColorVolume>,
    content_light_level_information: Option<ContentLightLevelInformation>,
    maximum_scene_luminance: Option<f32>,
}

impl BitstreamHighDynamicRangeMetadata {
    // A message replaces the one before it, so a level it leaves unknown does not fall back to the earlier message's.
    fn take_bitstream_metadata(&mut self, metadata: &ColorMetadata) {
        if metadata.mastering_display_color_volume.is_some() {
            self.mastering_display_color_volume = metadata.mastering_display_color_volume;
        }
        if metadata.content_light_level_information.is_some() {
            self.content_light_level_information = metadata.content_light_level_information;
        }
        if metadata.maximum_scene_luminance.is_some() {
            self.maximum_scene_luminance = metadata.maximum_scene_luminance;
        }
    }

    fn begin_frame(&mut self) {
        self.maximum_scene_luminance = None;
    }
}

enum VideoBitstreamMetadataTrackerImplementation {
    Generic,
    H264(NALUnitMetadataTracker),
    H265(H265MetadataTracker),
    AV1(BitstreamHighDynamicRangeMetadata),
}

impl VideoBitstreamMetadataTrackerImplementation {
    fn nal_unit_tracker(&mut self) -> Option<&mut NALUnitMetadataTracker> {
        match self {
            Self::H264(tracker) => Some(tracker),
            Self::H265(tracker) => Some(&mut tracker.nal_units),
            Self::Generic | Self::AV1(_) => None,
        }
    }

    fn high_dynamic_range_metadata(&self) -> Option<&BitstreamHighDynamicRangeMetadata> {
        match self {
            Self::Generic => None,
            Self::H264(tracker) => Some(&tracker.metadata),
            Self::H265(tracker) => Some(&tracker.nal_units.metadata),
            Self::AV1(metadata) => Some(metadata),
        }
    }
}

// Follows the metadata a video bitstream carries alongside its pictures. The scene peak is each frame's own, while
// the rest carries over to the frames that follow until the bitstream changes it or a new configuration starts over.
pub struct VideoBitstreamMetadataTracker {
    implementation: VideoBitstreamMetadataTrackerImplementation,
    latest_frame_container_maximum_scene_luminance: Option<f32>,
}

impl VideoBitstreamMetadataTracker {
    pub fn new(codec_id: CodecID, configuration: &[u8]) -> Self {
        let implementation = match codec_id {
            CodecID::H264 => VideoBitstreamMetadataTrackerImplementation::H264(NALUnitMetadataTracker::new()),
            CodecID::H265 => VideoBitstreamMetadataTrackerImplementation::H265(H265MetadataTracker::new()),
            CodecID::AV1 => {
                VideoBitstreamMetadataTrackerImplementation::AV1(BitstreamHighDynamicRangeMetadata::default())
            }
            _ => VideoBitstreamMetadataTrackerImplementation::Generic,
        };
        let mut tracker = Self {
            implementation,
            latest_frame_container_maximum_scene_luminance: None,
        };
        tracker.apply_configuration(configuration);
        tracker
    }

    fn apply_configuration(&mut self, configuration: &[u8]) {
        if configuration.is_empty() {
            if let Some(tracker) = self.implementation.nal_unit_tracker() {
                tracker.framing = NALUnitFraming::AnnexB;
            }
            return;
        }
        self.forget_stream();

        match &mut self.implementation {
            VideoBitstreamMetadataTrackerImplementation::Generic => {}
            VideoBitstreamMetadataTrackerImplementation::H264(tracker) => {
                if let Some(sets) = h264::parse_parameter_sets_from_configuration_record(configuration) {
                    tracker.framing = sets.nal_unit_framing();
                }
            }
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.apply_configuration(configuration),
            VideoBitstreamMetadataTrackerImplementation::AV1(metadata) => {
                let fixed_fields_size: usize = 4;
                if configuration.len() > fixed_fields_size {
                    metadata.take_bitstream_metadata(&av1::high_dynamic_range_metadata_of_obus(
                        &configuration[fixed_fields_size..],
                    ));
                }
            }
        }
    }

    pub fn apply_coded_frame(&mut self, coded_frame: &CodedFrame) {
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            self.apply_configuration(configuration);
        }
        self.begin_frame(coded_frame);
        self.apply_frame_data(coded_frame.data());
    }

    fn apply_frame_data(&mut self, data: &[u8]) {
        match &mut self.implementation {
            VideoBitstreamMetadataTrackerImplementation::Generic => {}
            VideoBitstreamMetadataTrackerImplementation::H264(tracker) => tracker.apply_h264_frame_data(data),
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.apply_frame_data(data),
            VideoBitstreamMetadataTrackerImplementation::AV1(metadata) => {
                metadata.take_bitstream_metadata(&av1::high_dynamic_range_metadata_of_obus(data));
            }
        }
    }

    // Forgets what the bitstream has said, as a seek calls for, but not what the configuration said.
    pub fn forget_stream(&mut self) {
        self.latest_frame_container_maximum_scene_luminance = None;
        match &mut self.implementation {
            VideoBitstreamMetadataTrackerImplementation::Generic => {}
            VideoBitstreamMetadataTrackerImplementation::H264(tracker) => tracker.forget_stream(),
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.forget_stream(),
            VideoBitstreamMetadataTrackerImplementation::AV1(metadata) => {
                *metadata = BitstreamHighDynamicRangeMetadata::default();
            }
        }
    }

    pub fn metadata(&self) -> ColorMetadata {
        // The frame starts from the scene peak its container gave it, which the bitstream may replace.
        let mut metadata = ColorMetadata {
            maximum_scene_luminance: self.latest_frame_container_maximum_scene_luminance,
            ..ColorMetadata::default()
        };
        if let Some(bitstream_metadata) = self.implementation.high_dynamic_range_metadata() {
            metadata.mastering_display_color_volume = bitstream_metadata.mastering_display_color_volume;
            metadata.content_light_level_information = bitstream_metadata.content_light_level_information;
            if bitstream_metadata.maximum_scene_luminance.is_some() {
                metadata.maximum_scene_luminance = bitstream_metadata.maximum_scene_luminance;
            }
        }
        metadata
    }

    // ITU-T H.265 (07/2024), F.14.3.8: what the latest frame says of how alpha relates to colour, which holds in output
    // order until a later frame says otherwise. Empty for a frame that says nothing.
    pub fn alpha_type_declared_by_frame(&self) -> Option<AlphaType> {
        match &self.implementation {
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.frame_alpha_type,
            _ => None,
        }
    }

    // What holds for the latest frame if no frame that comes out before it has said anything.
    pub fn alpha_type_of_configuration(&self) -> AlphaType {
        match &self.implementation {
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.configuration_alpha_type,
            _ => AlphaType::Unpremultiplied,
        }
    }

    fn begin_frame(&mut self, coded_frame: &CodedFrame) {
        self.latest_frame_container_maximum_scene_luminance = coded_frame.maximum_scene_luminance();
        match &mut self.implementation {
            VideoBitstreamMetadataTrackerImplementation::Generic => {}
            VideoBitstreamMetadataTrackerImplementation::H264(tracker) => tracker.begin_frame(),
            VideoBitstreamMetadataTrackerImplementation::H265(tracker) => tracker.begin_frame(),
            VideoBitstreamMetadataTrackerImplementation::AV1(metadata) => metadata.begin_frame(),
        }
    }
}

struct NALUnitMetadataTracker {
    framing: NALUnitFraming,
    metadata: BitstreamHighDynamicRangeMetadata,
    // A frame that starts a coded video sequence keeps only the values its own SEI messages gave.
    frame_gave_mastering_display_color_volume: bool,
    frame_gave_content_light_level_information: bool,
}

impl NALUnitMetadataTracker {
    fn new() -> Self {
        Self {
            framing: NALUnitFraming::AnnexB,
            metadata: BitstreamHighDynamicRangeMetadata::default(),
            frame_gave_mastering_display_color_volume: false,
            frame_gave_content_light_level_information: false,
        }
    }

    fn forget_stream(&mut self) {
        self.metadata = BitstreamHighDynamicRangeMetadata::default();
    }

    fn begin_frame(&mut self) {
        self.metadata.begin_frame();
        self.frame_gave_mastering_display_color_volume = false;
        self.frame_gave_content_light_level_information = false;
    }

    fn apply_h264_frame_data(&mut self, data: &[u8]) {
        for nal_unit in FrameNALUnitIterator::new(data, self.framing) {
            if nal_unit.is_empty() {
                continue;
            }
            let nal_unit_metadata = h264::high_dynamic_range_metadata_of_nal_unit(nal_unit);
            let begins_coded_video_sequence = h264::begins_coded_video_sequence(nal_unit[0]);
            self.take_nal_unit_metadata(&nal_unit_metadata, begins_coded_video_sequence);
        }
    }

    fn take_nal_unit_metadata(&mut self, nal_unit_metadata: &ColorMetadata, begins_coded_video_sequence: bool) {
        self.frame_gave_mastering_display_color_volume |= nal_unit_metadata.mastering_display_color_volume.is_some();
        self.frame_gave_content_light_level_information |= nal_unit_metadata.content_light_level_information.is_some();
        self.metadata.take_bitstream_metadata(nal_unit_metadata);

        // ITU-T H.265 (07/2024), D.3.28 and D.3.35: the messages only describe the coded video sequence they are part of.
        // They are prefix SEI messages, so any that the sequence's first picture carries came before this slice.
        if begins_coded_video_sequence {
            if !self.frame_gave_mastering_display_color_volume {
                self.metadata.mastering_display_color_volume = None;
            }
            if !self.frame_gave_content_light_level_information {
                self.metadata.content_light_level_information = None;
            }
        }
    }
}

struct H265MetadataTracker {
    nal_units: NALUnitMetadataTracker,
    next_picture_begins_coded_video_sequence: bool,
    configuration_alpha_type: AlphaType,
    frame_alpha_type: Option<AlphaType>,
    next_frame_begins_configuration: bool,
}

impl H265MetadataTracker {
    fn new() -> Self {
        Self {
            nal_units: NALUnitMetadataTracker::new(),
            next_picture_begins_coded_video_sequence: false,
            configuration_alpha_type: AlphaType::Unpremultiplied,
            frame_alpha_type: None,
            next_frame_begins_configuration: false,
        }
    }

    fn apply_configuration(&mut self, configuration: &[u8]) {
        self.configuration_alpha_type = AlphaType::Unpremultiplied;
        self.next_frame_begins_configuration = true;
        let Some(sets) = h265::parse_parameter_sets_from_configuration_record(configuration) else {
            return;
        };
        self.nal_units.framing = sets.nal_unit_framing();
        for nal_unit in &sets.supplemental_enhancement_information {
            if let Some(alpha_type) = h265::alpha_type_of_nal_unit(nal_unit) {
                self.configuration_alpha_type = alpha_type;
            }
        }
    }

    fn forget_stream(&mut self) {
        self.nal_units.forget_stream();
        self.frame_alpha_type = None;
        self.next_picture_begins_coded_video_sequence = false;
    }

    fn begin_frame(&mut self) {
        self.nal_units.begin_frame();
        // What an earlier configuration's frames said does not hold for the frames of a new one.
        self.frame_alpha_type = None;
        if std::mem::take(&mut self.next_frame_begins_configuration) {
            self.frame_alpha_type = Some(self.configuration_alpha_type);
        }
    }

    fn apply_frame_data(&mut self, data: &[u8]) {
        for nal_unit in FrameNALUnitIterator::new(data, self.nal_units.framing) {
            self.apply_nal_unit(nal_unit);
        }
    }

    fn apply_nal_unit(&mut self, nal_unit: &[u8]) {
        if nal_unit.is_empty() {
            return;
        }
        let Some(header) = h265::parse_nal_unit_header(nal_unit) else {
            return;
        };
        if h265::ends_coded_video_sequence(&header) {
            self.next_picture_begins_coded_video_sequence = true;
            return;
        }
        let nal_unit_metadata = h265::high_dynamic_range_metadata_of_nal_unit(nal_unit);
        if let Some(alpha_type) = h265::alpha_type_of_nal_unit(nal_unit) {
            self.frame_alpha_type = Some(alpha_type);
        }
        let mut begins_coded_video_sequence = h265::begins_coded_video_sequence(&header);
        if h265::is_coded_slice(&header) && header.nuh_layer_id == 0 {
            begins_coded_video_sequence |= std::mem::take(&mut self.next_picture_begins_coded_video_sequence);
        }
        self.nal_units
            .take_nal_unit_metadata(&nal_unit_metadata, begins_coded_video_sequence);

        // ITU-T H.265 (07/2024), F.14.3.8: alpha_channel_info() persists no further than its coded layer-wise video
        // sequence.
        if begins_coded_video_sequence && self.frame_alpha_type.is_none() {
            self.frame_alpha_type = Some(self.configuration_alpha_type);
        }
    }
}

#[cfg(test)]
mod tests;

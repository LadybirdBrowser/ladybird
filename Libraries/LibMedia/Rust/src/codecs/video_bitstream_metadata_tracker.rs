/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codecs::nal_unit::{FrameNALUnitIterator, NALUnitFraming, configuration_is_annex_b};
use crate::codecs::{av1, h264, h265};
use crate::coded_frame::CodedFrame;
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::AlphaType;

// Follows the metadata a video bitstream carries alongside its pictures. The scene peak is each frame's own, while
// the rest carries over to the frames that follow until the bitstream changes it or a new configuration starts over.
pub struct VideoBitstreamMetadataTracker {
    codec_id: CodecID,
    nal_unit_framing: NALUnitFraming,
    metadata: ColorMetadata,
    configuration_alpha_type: AlphaType,
    frame_alpha_type: Option<AlphaType>,
    // A frame that starts a coded video sequence keeps only the values its own SEI messages gave.
    frame_gave_mastering_display_color_volume: bool,
    frame_gave_content_light_level_information: bool,
    next_picture_begins_coded_video_sequence: bool,
    next_frame_begins_configuration: bool,
}

impl VideoBitstreamMetadataTracker {
    pub fn new(codec_id: CodecID, configuration: &[u8]) -> Self {
        let mut tracker = Self {
            codec_id,
            nal_unit_framing: NALUnitFraming::AnnexB,
            metadata: ColorMetadata::default(),
            configuration_alpha_type: AlphaType::Unpremultiplied,
            frame_alpha_type: None,
            frame_gave_mastering_display_color_volume: false,
            frame_gave_content_light_level_information: false,
            next_picture_begins_coded_video_sequence: false,
            next_frame_begins_configuration: false,
        };
        tracker.apply_configuration(configuration);
        tracker
    }

    // A format tracker that follows this metadata feeds it from its own walk of each frame.
    pub(crate) fn apply_configuration(&mut self, configuration: &[u8]) {
        if configuration_is_annex_b(self.codec_id, configuration) {
            self.nal_unit_framing = NALUnitFraming::AnnexB;
        }
        if configuration.is_empty() {
            return;
        }
        self.forget_stream();
        self.configuration_alpha_type = AlphaType::Unpremultiplied;
        self.next_frame_begins_configuration = true;

        match self.codec_id {
            CodecID::H264 => {
                if let Some(sets) = h264::parse_parameter_sets_from_configuration_record(configuration) {
                    self.nal_unit_framing = sets.nal_unit_framing();
                }
            }
            CodecID::H265 => {
                if let Some(sets) = h265::parse_parameter_sets_from_configuration_record(configuration) {
                    self.nal_unit_framing = sets.nal_unit_framing();
                    for nal_unit in &sets.supplemental_enhancement_information {
                        if let Some(alpha_type) = h265::alpha_type_of_nal_unit(nal_unit) {
                            self.configuration_alpha_type = alpha_type;
                        }
                    }
                }
            }
            CodecID::AV1 => {
                let fixed_fields_size: usize = 4;
                if configuration.len() > fixed_fields_size {
                    self.take_bitstream_metadata(&av1::high_dynamic_range_metadata_of_obus(
                        &configuration[fixed_fields_size..],
                    ));
                }
            }
            _ => {}
        }
    }

    // Takes the frame's new configuration if it has one, then gives back the metadata of the frame.
    pub fn apply_coded_frame(&mut self, coded_frame: &CodedFrame) -> &ColorMetadata {
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            self.apply_configuration(configuration);
        }
        self.begin_frame(coded_frame);
        self.apply_frame_data(coded_frame.data());
        &self.metadata
    }

    pub(crate) fn apply_frame_data(&mut self, data: &[u8]) {
        match self.codec_id {
            CodecID::H264 | CodecID::H265 => {
                for nal_unit in FrameNALUnitIterator::new(data, self.nal_unit_framing) {
                    self.apply_nal_unit(nal_unit);
                }
            }
            CodecID::AV1 => {
                self.take_bitstream_metadata(&av1::high_dynamic_range_metadata_of_obus(data));
            }
            _ => {}
        }
    }

    // Forgets what the bitstream has said, as a seek calls for, but not what the configuration said.
    pub fn forget_stream(&mut self) {
        self.metadata = ColorMetadata::default();
        self.frame_alpha_type = None;
        self.next_picture_begins_coded_video_sequence = false;
    }

    pub fn metadata(&self) -> &ColorMetadata {
        &self.metadata
    }

    // ITU-T H.265 (07/2024), F.14.3.8: what the latest frame says of how alpha relates to colour, which holds in output
    // order until a later frame says otherwise. Empty for a frame that says nothing.
    pub fn alpha_type_declared_by_frame(&self) -> Option<AlphaType> {
        self.frame_alpha_type
    }

    // What holds for the latest frame if no frame that comes out before it has said anything.
    pub fn alpha_type_of_configuration(&self) -> AlphaType {
        self.configuration_alpha_type
    }

    // A message replaces the one before it, so a level it leaves unknown does not fall back to the earlier message's.
    fn take_bitstream_metadata(&mut self, metadata: &ColorMetadata) {
        if metadata.mastering_display_color_volume.is_some() {
            self.metadata.mastering_display_color_volume = metadata.mastering_display_color_volume;
        }
        if metadata.content_light_level_information.is_some() {
            self.metadata.content_light_level_information = metadata.content_light_level_information;
        }
        if metadata.maximum_scene_luminance.is_some() {
            self.metadata.maximum_scene_luminance = metadata.maximum_scene_luminance;
        }
    }

    // The frame starts from the scene peak its container gave it, which the bitstream may replace.
    pub(crate) fn begin_frame(&mut self, coded_frame: &CodedFrame) {
        self.metadata.maximum_scene_luminance = coded_frame.maximum_scene_luminance();
        self.frame_gave_mastering_display_color_volume = false;
        self.frame_gave_content_light_level_information = false;
        // What an earlier configuration's frames said does not hold for the frames of a new one.
        self.frame_alpha_type = None;
        if std::mem::take(&mut self.next_frame_begins_configuration) {
            self.frame_alpha_type = Some(self.configuration_alpha_type);
        }
    }

    pub(crate) fn apply_nal_unit(&mut self, nal_unit: &[u8]) {
        if nal_unit.is_empty() {
            return;
        }

        let nal_unit_metadata;
        let mut begins_coded_video_sequence;
        if self.codec_id == CodecID::H264 {
            nal_unit_metadata = h264::high_dynamic_range_metadata_of_nal_unit(nal_unit);
            begins_coded_video_sequence = h264::begins_coded_video_sequence(nal_unit[0]);
        } else if self.codec_id == CodecID::H265 {
            let Some(header) = h265::parse_nal_unit_header(nal_unit) else {
                return;
            };
            if h265::ends_coded_video_sequence(&header) {
                self.next_picture_begins_coded_video_sequence = true;
                return;
            }
            nal_unit_metadata = h265::high_dynamic_range_metadata_of_nal_unit(nal_unit);
            if let Some(alpha_type) = h265::alpha_type_of_nal_unit(nal_unit) {
                self.frame_alpha_type = Some(alpha_type);
            }
            begins_coded_video_sequence = h265::begins_coded_video_sequence(&header);
            if h265::is_coded_slice(&header) && header.nuh_layer_id == 0 {
                begins_coded_video_sequence |= std::mem::take(&mut self.next_picture_begins_coded_video_sequence);
            }
        } else {
            return;
        }

        self.frame_gave_mastering_display_color_volume |= nal_unit_metadata.mastering_display_color_volume.is_some();
        self.frame_gave_content_light_level_information |= nal_unit_metadata.content_light_level_information.is_some();
        self.take_bitstream_metadata(&nal_unit_metadata);

        // ITU-T H.265 (07/2024), D.3.28 and D.3.35: the messages only describe the coded video sequence they are part of.
        // They are prefix SEI messages, so any that the sequence's first picture carries came before this slice.
        if begins_coded_video_sequence {
            if !self.frame_gave_mastering_display_color_volume {
                self.metadata.mastering_display_color_volume = None;
            }
            if !self.frame_gave_content_light_level_information {
                self.metadata.content_light_level_information = None;
            }
            // ITU-T H.265 (07/2024), F.14.3.8: alpha_channel_info() persists no further than its coded layer-wise video
            // sequence.
            if self.frame_alpha_type.is_none() {
                self.frame_alpha_type = Some(self.configuration_alpha_type);
            }
        }
    }
}

#[cfg(test)]
mod tests;

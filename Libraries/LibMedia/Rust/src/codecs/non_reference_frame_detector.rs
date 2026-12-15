/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codecs::nal_unit::{FrameNALUnitIterator, NALUnitFraming, configuration_is_annex_b};
use crate::codecs::{h264, h265};
use crate::coded_frame::CodedFrame;

// Recognizes the coded frames that no other frame is predicted from, which only need decoding to be shown. Frames
// carry the stream parameters this depends on, so every frame of a track must pass through it in decode order.
#[derive(Clone, Debug)]
pub struct NonReferenceFrameDetector {
    codec_id: CodecID,
    // Empty while the frames cannot be split into NAL units, so that none of them is reported.
    nal_unit_framing: Option<NALUnitFraming>,
    // Taken over every H.265 SPS since the last configuration, since overestimating it only leaves frames unreported.
    highest_temporal_id: Option<u8>,
}

impl Default for NonReferenceFrameDetector {
    fn default() -> Self {
        Self {
            codec_id: CodecID::Unknown,
            nal_unit_framing: None,
            highest_temporal_id: None,
        }
    }
}

impl NonReferenceFrameDetector {
    pub fn frame_is_non_reference(&mut self, frame: &CodedFrame) -> bool {
        if let Some(configuration) = frame.new_codec_configuration() {
            self.codec_id = frame.codec_id();
            self.apply_codec_configuration(configuration);
        } else if frame.codec_id() != self.codec_id {
            self.codec_id = frame.codec_id();
            self.nal_unit_framing = None;
        }

        match self.codec_id {
            CodecID::H264 => self.h264_frame_is_non_reference(frame.data()),
            CodecID::H265 => self.h265_frame_is_non_reference(frame.data()),
            _ => false,
        }
    }

    fn apply_codec_configuration(&mut self, configuration: &[u8]) {
        self.nal_unit_framing = None;
        self.highest_temporal_id = None;

        if configuration_is_annex_b(self.codec_id, configuration) {
            self.nal_unit_framing = Some(NALUnitFraming::AnnexB);
            return;
        }
        match self.codec_id {
            CodecID::H264 => {
                let sets = h264::parse_parameter_sets_from_configuration_record(configuration);
                self.nal_unit_framing = sets.map(|sets| sets.nal_unit_framing());
            }
            CodecID::H265 => {
                let Some(sets) = h265::parse_parameter_sets_from_configuration_record(configuration) else {
                    return;
                };
                for nal_unit in &sets.sequence {
                    let Some(sequence_set) = h265::parse_sequence_parameter_set(nal_unit) else {
                        return;
                    };
                    self.highest_temporal_id = self
                        .highest_temporal_id
                        .max(Some(sequence_set.sps_max_sub_layers_minus1));
                }
                self.nal_unit_framing = Some(sets.nal_unit_framing());
            }
            _ => {}
        }
    }

    fn h264_frame_is_non_reference(&self, data: &[u8]) -> bool {
        let Some(nal_unit_framing) = self.nal_unit_framing else {
            return false;
        };

        // A parameter set must reach the decoder, whichever picture it travels with.
        let mut saw_coded_slice = false;
        let mut iterator = FrameNALUnitIterator::new(data, nal_unit_framing);
        for nal_unit in iterator.by_ref() {
            let header = nal_unit[0];
            if h264::is_parameter_set(header) {
                return false;
            }
            if !h264::is_coded_slice(header) {
                continue;
            }
            if h264::nal_ref_idc(header) != 0 {
                return false;
            }
            saw_coded_slice = true;
        }
        saw_coded_slice && !iterator.has_error()
    }

    fn h265_frame_is_non_reference(&mut self, data: &[u8]) -> bool {
        let Some(nal_unit_framing) = self.nal_unit_framing else {
            return false;
        };

        // A parameter set must reach the decoder, whichever picture it travels with. Its SPS still has to be read, so
        // that the frames after it are judged by the sub-layers it allows.
        let mut saw_parameter_set = false;
        let mut saw_coded_slice = false;
        let mut every_coded_slice_is_sub_layer_non_reference = true;
        let mut slice_temporal_id: u8 = 0;
        let mut iterator = FrameNALUnitIterator::new(data, nal_unit_framing);
        for nal_unit in iterator.by_ref() {
            let Some(header) = h265::parse_nal_unit_header(nal_unit) else {
                continue;
            };
            if h265::is_parameter_set(&header) {
                saw_parameter_set = true;
                if header.nuh_layer_id != 0 {
                    continue;
                }
                if let Some(sequence_set) = h265::parse_sequence_parameter_set(nal_unit) {
                    self.highest_temporal_id = self
                        .highest_temporal_id
                        .max(Some(sequence_set.sps_max_sub_layers_minus1));
                }
                continue;
            }
            if !h265::is_coded_slice(&header) {
                continue;
            }
            saw_coded_slice = true;
            slice_temporal_id = slice_temporal_id.max(header.temporal_id);
            if !h265::is_sub_layer_non_reference(&header) {
                every_coded_slice_is_sub_layer_non_reference = false;
            }
        }
        if iterator.has_error() || saw_parameter_set || !saw_coded_slice {
            return false;
        }
        // ITU-T H.265 (07/2024), 7.4.2.2: an SLNR picture is only discardable for pictures at its own TemporalId.
        every_coded_slice_is_sub_layer_non_reference && Some(slice_temporal_id) == self.highest_temporal_id
    }
}

#[cfg(test)]
mod tests;

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::{ParsedCodec, parse_configuration_record};
use crate::codecs::nal_unit::{AnnexBNALUnitIterator, NALUnitFraming, NALUnitIterator};
use crate::codecs::video_bitstream_metadata_tracker::VideoBitstreamMetadataTracker;
use crate::codecs::{av1, h264, h265, vp8, vp9};
use crate::coded_frame::CodedFrame;
use crate::color::coding_independent_code_points::{
    CodingIndependentCodePoints, ColorPrimaries, MatrixCoefficients, TransferCharacteristics, VideoFullRangeFlag,
};
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use ak::error::ErrorOr;

// The state that StreamFormatTracker gives the trackers of each codec to update.
pub struct StreamFormatTrackerState {
    configured_codec: ParsedCodec,
    bitstream_codec: Option<ParsedCodec>,
    parsed_codec: ParsedCodec,
    format_changed: bool,
    bitstream_metadata_tracker: Option<VideoBitstreamMetadataTracker>,
}

impl StreamFormatTrackerState {
    fn note_format_change(&mut self) {
        self.format_changed = true;
    }

    fn set_bitstream_codec(&mut self, codec: Option<ParsedCodec>) {
        self.bitstream_codec = codec;
        self.update_parsed_codec();
    }

    fn has_bitstream_codec(&self) -> bool {
        self.bitstream_codec.is_some()
    }

    // A frame whose headers are not split into NAL units is handed to the metadata tracker whole.
    fn apply_frame_data_to_metadata(&mut self, data: &[u8]) {
        if let Some(tracker) = &mut self.bitstream_metadata_tracker {
            tracker.apply_frame_data(data);
        }
    }

    fn apply_nal_unit_to_metadata(&mut self, nal_unit: &[u8]) {
        if let Some(tracker) = &mut self.bitstream_metadata_tracker {
            tracker.apply_nal_unit(nal_unit);
        }
    }

    fn update_parsed_codec(&mut self) {
        self.parsed_codec = self.configured_codec;
        if let Some(bitstream_codec) = &self.bitstream_codec {
            self.parsed_codec.adopt_specified_values(bitstream_codec);
        }
    }
}

#[allow(clippy::large_enum_variant)]
pub enum StreamFormatTrackerImplementation {
    Generic,
    H264(H264StreamFormatTracker),
    H265(H265StreamFormatTracker),
    VP8(VP8StreamFormatTracker),
    VP9(VP9StreamFormatTracker),
    AV1(AV1StreamFormatTracker),
}

// Follows the format of a stream through its configurations and the sequence-level headers in its bitstream. The codec
// it describes takes the parameters the bitstream carries over those that the configuration gave.
pub struct StreamFormatTracker {
    state: StreamFormatTrackerState,
    implementation: StreamFormatTrackerImplementation,
}

impl StreamFormatTracker {
    // The framing applies to H.264 and H.265 frames until a configuration record is applied.
    pub fn create(
        configured_codec: &ParsedCodec,
        configuration: &[u8],
        nal_unit_framing: NALUnitFraming,
    ) -> DecoderErrorOr<Box<StreamFormatTracker>> {
        let implementation = match configured_codec.codec_id() {
            CodecID::H264 => StreamFormatTrackerImplementation::H264(H264StreamFormatTracker::new(nal_unit_framing)),
            CodecID::H265 => StreamFormatTrackerImplementation::H265(H265StreamFormatTracker::new(nal_unit_framing)),
            CodecID::VP8 => StreamFormatTrackerImplementation::VP8(VP8StreamFormatTracker::new()),
            CodecID::VP9 => StreamFormatTrackerImplementation::VP9(VP9StreamFormatTracker::new()),
            CodecID::AV1 => StreamFormatTrackerImplementation::AV1(AV1StreamFormatTracker::new()),
            _ => StreamFormatTrackerImplementation::Generic,
        };
        let mut tracker = Box::new(StreamFormatTracker::new(configured_codec, implementation));
        tracker.apply_configuration(configuration)?;
        Ok(tracker)
    }

    fn new(configured_codec: &ParsedCodec, implementation: StreamFormatTrackerImplementation) -> Self {
        Self {
            state: StreamFormatTrackerState {
                configured_codec: *configured_codec,
                bitstream_codec: None,
                parsed_codec: *configured_codec,
                format_changed: false,
                bitstream_metadata_tracker: None,
            },
            implementation,
        }
    }

    // Also follows the metadata each frame carries alongside its picture, in the same pass over its data. Call before
    // anything is applied.
    pub fn follow_bitstream_metadata(&mut self) {
        self.state.bitstream_metadata_tracker = Some(VideoBitstreamMetadataTracker::new(self.codec_id(), &[]));
    }

    pub fn bitstream_metadata_tracker(&mut self) -> &mut VideoBitstreamMetadataTracker {
        self.state.bitstream_metadata_tracker.as_mut().unwrap()
    }

    // Each returns whether the format may have changed. A change made before an error is returned by the next call.
    pub fn apply_configuration(&mut self, configuration: &[u8]) -> DecoderErrorOr<bool> {
        self.start_configuration(configuration)?;
        Ok(std::mem::take(&mut self.state.format_changed))
    }

    fn start_configuration(&mut self, configuration: &[u8]) -> DecoderErrorOr<()> {
        if configuration.is_empty() {
            return Ok(());
        }
        self.state.note_format_change();
        self.start_from_configuration(configuration)?;
        if let Some(tracker) = &mut self.state.bitstream_metadata_tracker {
            tracker.apply_configuration(configuration);
        }
        if let Some(codec) = parse_configuration_record(self.codec_id(), configuration) {
            self.state.configured_codec = codec;
        }
        self.state.update_parsed_codec();
        Ok(())
    }

    // Takes the frame's new configuration if it has one, then what its headers say about the format.
    pub fn apply_coded_frame(&mut self, coded_frame: &CodedFrame) -> DecoderErrorOr<bool> {
        assert!(coded_frame.codec_id() == self.codec_id());
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            self.start_configuration(configuration)?;
        }
        if let Some(tracker) = &mut self.state.bitstream_metadata_tracker {
            tracker.begin_frame(coded_frame);
        }
        self.apply_frame_headers(coded_frame.data())?;
        Ok(std::mem::take(&mut self.state.format_changed))
    }

    // Takes what a frame's headers say about the format, for a stream whose metadata is not followed.
    pub fn apply_frame_data(&mut self, data: &[u8]) -> DecoderErrorOr<bool> {
        assert!(self.state.bitstream_metadata_tracker.is_none());
        self.apply_frame_headers(data)?;
        Ok(std::mem::take(&mut self.state.format_changed))
    }

    pub fn codec_id(&self) -> CodecID {
        self.state.configured_codec.codec_id()
    }

    pub fn parsed_codec(&self) -> &ParsedCodec {
        &self.state.parsed_codec
    }

    pub fn implementation(&self) -> &StreamFormatTrackerImplementation {
        &self.implementation
    }

    // The size of the pictures that the latest frames decode to, once the headers applied have said it.
    pub fn picture_size(&self) -> Option<IntSize> {
        match &self.implementation {
            StreamFormatTrackerImplementation::Generic | StreamFormatTrackerImplementation::AV1(_) => None,
            StreamFormatTrackerImplementation::H264(tracker) => tracker.picture_size(),
            StreamFormatTrackerImplementation::H265(tracker) => tracker.picture_size(),
            StreamFormatTrackerImplementation::VP8(tracker) => tracker.picture_size(),
            StreamFormatTrackerImplementation::VP9(tracker) => tracker.picture_size(),
        }
    }

    // The configuration record that a container would give for the frames applied, once their headers have said
    // enough to fill one in. H.264 and H.265 records are for frames whose NAL units each follow a four-byte length.
    pub fn configuration_record(&self) -> Option<Box<[u8]>> {
        match &self.implementation {
            StreamFormatTrackerImplementation::Generic => None,
            StreamFormatTrackerImplementation::H264(tracker) => tracker.configuration_record(),
            StreamFormatTrackerImplementation::H265(tracker) => tracker.configuration_record(),
            StreamFormatTrackerImplementation::VP8(tracker) => tracker.configuration_record(),
            StreamFormatTrackerImplementation::VP9(tracker) => tracker.configuration_record(),
            StreamFormatTrackerImplementation::AV1(tracker) => tracker.configuration_record(),
        }
    }

    fn start_from_configuration(&mut self, configuration: &[u8]) -> DecoderErrorOr<()> {
        let state = &mut self.state;
        match &mut self.implementation {
            StreamFormatTrackerImplementation::Generic | StreamFormatTrackerImplementation::VP8(_) => {}
            StreamFormatTrackerImplementation::H264(tracker) => {
                tracker.start_from_configuration(state, configuration)?;
            }
            StreamFormatTrackerImplementation::H265(tracker) => {
                tracker.start_from_configuration(state, configuration)?;
            }
            StreamFormatTrackerImplementation::VP9(tracker) => tracker.start_from_configuration(state, configuration),
            StreamFormatTrackerImplementation::AV1(tracker) => tracker.start_from_configuration(state, configuration),
        }
        Ok(())
    }

    fn apply_frame_headers(&mut self, data: &[u8]) -> DecoderErrorOr<()> {
        let state = &mut self.state;
        match &mut self.implementation {
            StreamFormatTrackerImplementation::Generic => {}
            StreamFormatTrackerImplementation::H264(tracker) => tracker.apply_frame_headers(state, data)?,
            StreamFormatTrackerImplementation::H265(tracker) => tracker.apply_frame_headers(state, data)?,
            StreamFormatTrackerImplementation::VP8(tracker) => tracker.apply_frame_headers(state, data),
            StreamFormatTrackerImplementation::VP9(tracker) => tracker.apply_frame_headers(state, data),
            StreamFormatTrackerImplementation::AV1(tracker) => tracker.apply_frame_headers(state, data),
        }
        Ok(())
    }
}

fn stored_parameter_set(result: ErrorOr<bool>) -> DecoderErrorOr<bool> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    if error.is_errno() && error.code() == libc::ENOMEM {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::Memory,
            "Failed to store a parameter set",
        ));
    }
    Err(DecoderError::corrupted(error.string_literal()))
}

fn apply_nal_units(
    data: &[u8],
    framing: NALUnitFraming,
    nal_unit_length_size: u8,
    codec_name: &str,
    mut apply_nal_unit: impl FnMut(&[u8]) -> DecoderErrorOr<()>,
) -> DecoderErrorOr<()> {
    if framing == NALUnitFraming::AnnexB {
        for nal_unit in AnnexBNALUnitIterator::new(data) {
            apply_nal_unit(nal_unit)?;
        }
        return Ok(());
    }
    let mut iterator = NALUnitIterator::new(data, nal_unit_length_size);
    for nal_unit in iterator.by_ref() {
        apply_nal_unit(nal_unit)?;
    }
    if iterator.has_error() {
        return Err(DecoderError::format(
            DecoderErrorCategory::Corrupted,
            format_args!("Invalid {codec_name} NAL unit length"),
        ));
    }
    Ok(())
}

pub struct H264StreamFormatTracker {
    parameter_sets: h264::ParameterSetStore,
    nal_unit_framing: NALUnitFraming,
    nal_unit_length_size: u8,
    slice_picture_parameter_set_id: Option<u8>,
}

impl H264StreamFormatTracker {
    fn new(nal_unit_framing: NALUnitFraming) -> Self {
        Self {
            parameter_sets: h264::ParameterSetStore::new(),
            nal_unit_framing,
            nal_unit_length_size: 4,
            slice_picture_parameter_set_id: None,
        }
    }

    pub fn parameter_sets(&self) -> &h264::ParameterSetStore {
        &self.parameter_sets
    }

    pub fn nal_unit_length_size(&self) -> u8 {
        self.nal_unit_length_size
    }

    fn configuration_record(&self) -> Option<Box<[u8]>> {
        h264::configuration_record_from_parameter_sets(&self.parameter_sets)
    }

    fn start_from_configuration(
        &mut self,
        state: &mut StreamFormatTrackerState,
        configuration: &[u8],
    ) -> DecoderErrorOr<()> {
        let Some(sets) = h264::parse_parameter_sets_from_configuration_record(configuration) else {
            return Err(DecoderError::corrupted("Invalid H.264 configuration record"));
        };

        self.parameter_sets = h264::ParameterSetStore::new();
        self.nal_unit_framing = NALUnitFraming::LengthPrefixed;
        self.nal_unit_length_size = sets.nal_unit_length_size;
        self.slice_picture_parameter_set_id = None;
        state.set_bitstream_codec(None);
        for nal_unit in &sets.sequence {
            self.apply_nal_unit(state, nal_unit)?;
        }
        for nal_unit in &sets.picture {
            self.apply_nal_unit(state, nal_unit)?;
        }
        Ok(())
    }

    fn apply_frame_headers(&mut self, state: &mut StreamFormatTrackerState, data: &[u8]) -> DecoderErrorOr<()> {
        let previous_picture_size = self.picture_size();
        let mut has_found_slice = false;
        let nal_unit_framing = self.nal_unit_framing;
        let nal_unit_length_size = self.nal_unit_length_size;
        apply_nal_units(data, nal_unit_framing, nal_unit_length_size, "H.264", |nal_unit| {
            state.apply_nal_unit_to_metadata(nal_unit);
            if !has_found_slice && let Some(id) = h264::picture_parameter_set_id_of_slice(nal_unit) {
                self.slice_picture_parameter_set_id = Some(id);
                has_found_slice = true;
            }
            self.apply_nal_unit(state, nal_unit)
        })?;
        // A slice may switch to parameter sets that were already stored, which changes the size without changing them.
        if self.picture_size() != previous_picture_size {
            state.note_format_change();
        }
        Ok(())
    }

    // The size given by the SPS that the latest slice refers to through its PPS.
    pub fn picture_size(&self) -> Option<IntSize> {
        let slice_picture_parameter_set_id = self.slice_picture_parameter_set_id?;
        let picture_parameter_set = self
            .parameter_sets
            .picture_parameter_set(slice_picture_parameter_set_id)?;
        let sequence_parameter_set = self
            .parameter_sets
            .sequence_parameter_set(picture_parameter_set.parameters.seq_parameter_set_id)?;
        if sequence_parameter_set.parameters.width == 0 || sequence_parameter_set.parameters.height == 0 {
            return None;
        }
        let parameters = &sequence_parameter_set.parameters;
        Some(IntSize::new(parameters.width as i32, parameters.height as i32))
    }

    fn apply_nal_unit(&mut self, state: &mut StreamFormatTrackerState, nal_unit: &[u8]) -> DecoderErrorOr<()> {
        if !stored_parameter_set(self.parameter_sets.apply_nal_unit(nal_unit))? {
            return Ok(());
        }
        state.note_format_change();
        if let Some(set) = h264::parse_sequence_parameter_set(nal_unit) {
            state.set_bitstream_codec(Some(ParsedCodec::from_h264(h264::Parameters {
                profile_idc: set.profile_idc,
                constraint_set_flags: set.constraint_set_flags,
                level_idc: set.level_idc,
            })));
        }
        Ok(())
    }
}

// What the coded slices of the last frame applied say about how it relates to random access.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessUnit {
    pub is_random_access_point: bool,
    // The random access point's leading pictures may reference pictures that precede it.
    pub begins_open_gop: bool,
    pub is_open_gop_leading_picture: bool,
}

pub struct H265StreamFormatTracker {
    parameter_sets: h265::ParameterSetStore,
    nal_unit_framing: NALUnitFraming,
    nal_unit_length_size: u8,
    slice_picture_parameter_set_id: Option<u8>,
    access_unit: AccessUnit,
}

impl H265StreamFormatTracker {
    fn new(nal_unit_framing: NALUnitFraming) -> Self {
        Self {
            parameter_sets: h265::ParameterSetStore::new(),
            nal_unit_framing,
            nal_unit_length_size: 4,
            slice_picture_parameter_set_id: None,
            access_unit: AccessUnit::default(),
        }
    }

    pub fn parameter_sets(&self) -> &h265::ParameterSetStore {
        &self.parameter_sets
    }

    pub fn nal_unit_length_size(&self) -> u8 {
        self.nal_unit_length_size
    }

    fn configuration_record(&self) -> Option<Box<[u8]>> {
        h265::configuration_record_from_parameter_sets(&self.parameter_sets)
    }

    pub fn access_unit(&self) -> &AccessUnit {
        &self.access_unit
    }

    fn start_from_configuration(
        &mut self,
        state: &mut StreamFormatTrackerState,
        configuration: &[u8],
    ) -> DecoderErrorOr<()> {
        let Some(sets) = h265::parse_parameter_sets_from_configuration_record(configuration) else {
            return Err(DecoderError::corrupted("Invalid H.265 configuration record"));
        };

        self.parameter_sets = h265::ParameterSetStore::new();
        self.nal_unit_framing = NALUnitFraming::LengthPrefixed;
        self.nal_unit_length_size = sets.nal_unit_length_size;
        self.slice_picture_parameter_set_id = None;
        state.set_bitstream_codec(None);
        for nal_unit in &sets.video {
            self.apply_nal_unit(state, nal_unit)?;
        }
        for nal_unit in &sets.sequence {
            self.apply_nal_unit(state, nal_unit)?;
        }
        for nal_unit in &sets.picture {
            self.apply_nal_unit(state, nal_unit)?;
        }
        for nal_unit in &sets.enhancement_layer {
            self.apply_nal_unit(state, nal_unit)?;
        }
        Ok(())
    }

    // The size within the conformance window of the SPS that the latest slice refers to through its PPS.
    pub fn picture_size(&self) -> Option<IntSize> {
        let slice_picture_parameter_set_id = self.slice_picture_parameter_set_id?;
        let picture_parameter_set = self
            .parameter_sets
            .picture_parameter_set(slice_picture_parameter_set_id)?;
        let sequence_parameter_set = self
            .parameter_sets
            .sequence_parameter_set(picture_parameter_set.parameters.pps_seq_parameter_set_id)?;
        if sequence_parameter_set.parameters.width == 0 || sequence_parameter_set.parameters.height == 0 {
            return None;
        }
        let parameters = &sequence_parameter_set.parameters;
        Some(IntSize::new(parameters.width as i32, parameters.height as i32))
    }

    fn apply_frame_headers(&mut self, state: &mut StreamFormatTrackerState, data: &[u8]) -> DecoderErrorOr<()> {
        self.access_unit = AccessUnit::default();
        let previous_picture_size = self.picture_size();
        let mut has_found_slice = false;
        let nal_unit_framing = self.nal_unit_framing;
        let nal_unit_length_size = self.nal_unit_length_size;
        apply_nal_units(data, nal_unit_framing, nal_unit_length_size, "H.265", |nal_unit| {
            state.apply_nal_unit_to_metadata(nal_unit);
            if let Some(header) = h265::parse_nal_unit_header(nal_unit)
                && h265::is_coded_slice(&header)
            {
                self.access_unit.is_random_access_point |= h265::is_random_access_point(&header);
                self.access_unit.begins_open_gop |= h265::has_random_access_skipped_leading_pictures(&header);
                self.access_unit.is_open_gop_leading_picture |= h265::is_random_access_skipped_leading(&header);
            }
            if !has_found_slice && let Some(id) = h265::picture_parameter_set_id_of_slice(nal_unit) {
                self.slice_picture_parameter_set_id = Some(id);
                has_found_slice = true;
            }
            self.apply_nal_unit(state, nal_unit)
        })?;
        // A slice may switch to parameter sets that were already stored, which changes the size without changing them.
        if self.picture_size() != previous_picture_size {
            state.note_format_change();
        }
        Ok(())
    }

    fn apply_nal_unit(&mut self, state: &mut StreamFormatTrackerState, nal_unit: &[u8]) -> DecoderErrorOr<()> {
        if !stored_parameter_set(self.parameter_sets.apply_nal_unit(nal_unit))? {
            return Ok(());
        }
        state.note_format_change();
        // An enhancement layer's sets describe pictures that accompany the stream's own, such as their alpha.
        let header = h265::parse_nal_unit_header(nal_unit);
        if header.is_none_or(|header| header.nuh_layer_id != 0) {
            return Ok(());
        }
        if let Some(set) = h265::parse_sequence_parameter_set(nal_unit) {
            state.set_bitstream_codec(Some(ParsedCodec::from_h265(set.parameters)));
        }
        Ok(())
    }
}

pub struct VP8StreamFormatTracker {
    keyframe_header: Option<vp8::KeyframeHeader>,
}

impl VP8StreamFormatTracker {
    fn new() -> Self {
        Self { keyframe_header: None }
    }

    fn apply_frame_headers(&mut self, state: &mut StreamFormatTrackerState, data: &[u8]) {
        let header = vp8::parse_keyframe_header(data);
        if header.is_none() || header == self.keyframe_header {
            return;
        }
        self.keyframe_header = header;
        state.note_format_change();
    }

    // These are what the last keyframe gave.
    pub fn picture_size(&self) -> Option<IntSize> {
        let keyframe_header = self.keyframe_header.as_ref()?;
        Some(keyframe_header.size)
    }

    pub fn configuration_record(&self) -> Option<Box<[u8]>> {
        let keyframe_header = self.keyframe_header.as_ref()?;
        // VP8 is always 8-bit 4:2:0, and its colour space isn't one that CICP describes.
        let parameters = vp9::Parameters {
            profile: keyframe_header.profile,
            level: None,
            bit_depth: 8,
            color_parameters: vp9::ColorParameters {
                subsampling: Subsampling::yuv420(),
                cicp: CodingIndependentCodePoints::new(
                    ColorPrimaries::Unspecified,
                    TransferCharacteristics::Unspecified,
                    MatrixCoefficients::Unspecified,
                    VideoFullRangeFlag::Studio,
                ),
            },
        };
        Some(Box::new(vp9::configuration_record(&parameters)))
    }
}

pub struct VP9StreamFormatTracker {
    frame_header: Option<vp9::FrameHeader>,
}

impl VP9StreamFormatTracker {
    fn new() -> Self {
        Self { frame_header: None }
    }

    // The header of the last key or intra-only frame.
    pub fn frame_header(&self) -> &Option<vp9::FrameHeader> {
        &self.frame_header
    }

    // The last frame header is kept, since the frames up to the next keyframe still decode in its format.
    fn start_from_configuration(&mut self, state: &mut StreamFormatTrackerState, _: &[u8]) {
        state.set_bitstream_codec(None);
    }

    fn apply_frame_headers(&mut self, state: &mut StreamFormatTrackerState, data: &[u8]) {
        let Some(header) = vp9::parse_frame_header(data) else {
            return;
        };
        if Some(header) == self.frame_header && state.has_bitstream_codec() {
            return;
        }
        self.frame_header = Some(header);
        state.set_bitstream_codec(Some(ParsedCodec::from_vp9(header.parameters())));
        state.note_format_change();
    }

    pub fn picture_size(&self) -> Option<IntSize> {
        let frame_header = self.frame_header.as_ref()?;
        if frame_header.size.is_empty() {
            return None;
        }
        Some(frame_header.size)
    }

    pub fn configuration_record(&self) -> Option<Box<[u8]>> {
        let frame_header = self.frame_header.as_ref()?;
        Some(Box::new(vp9::configuration_record(&frame_header.parameters())))
    }
}

pub struct AV1StreamFormatTracker {
    sequence_header: Option<av1::SequenceHeader>,
}

impl AV1StreamFormatTracker {
    fn new() -> Self {
        Self { sequence_header: None }
    }

    pub fn sequence_header(&self) -> &Option<av1::SequenceHeader> {
        &self.sequence_header
    }

    // https://aomediacodec.github.io/av1-isobmff/#av1codecconfigurationbox-syntax
    fn start_from_configuration(&mut self, state: &mut StreamFormatTrackerState, configuration: &[u8]) {
        // Without a sequence header of its own, the last one is kept for the frames that follow, which may carry none.
        let fixed_fields_size: usize = 4;
        state.set_bitstream_codec(None);
        if configuration.len() > fixed_fields_size {
            self.apply_sequence_header(state, &configuration[fixed_fields_size..]);
        }
    }

    fn apply_frame_headers(&mut self, state: &mut StreamFormatTrackerState, data: &[u8]) {
        state.apply_frame_data_to_metadata(data);
        self.apply_sequence_header(state, data);
    }

    pub fn configuration_record(&self) -> Option<Box<[u8]>> {
        let sequence_header = self.sequence_header.as_ref()?;
        Some(Box::new(av1::configuration_record(&sequence_header.parameters)))
    }

    fn apply_sequence_header(&mut self, state: &mut StreamFormatTrackerState, obus: &[u8]) {
        let Some(header) = av1::parse_sequence_header(obus) else {
            return;
        };
        if Some(header) == self.sequence_header && state.has_bitstream_codec() {
            return;
        }
        self.sequence_header = Some(header);
        state.set_bitstream_codec(Some(ParsedCodec::from_av1(header.parameters)));
        state.note_format_change();
    }
}

#[cfg(test)]
mod tests;

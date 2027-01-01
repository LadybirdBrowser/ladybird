/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::frame_flags::{FrameFlags, has_flag};
use crate::video_frame_pool::VideoFrameStorage;
use ak::time::Duration;
use std::ops::Range;
use std::sync::Arc;

// A frame holds either its bytes or, for a picture that is in a frame's storage already, that storage.
#[derive(Clone, Debug)]
enum FrameData {
    Bytes(Box<[u8]>),
    Picture(Arc<VideoFrameStorage>),
}

#[derive(Clone, Debug)]
pub struct CodedFrame {
    codec_id: CodecID,
    flags: FrameFlags,
    // Stored here to fit in padding.
    maximum_scene_luminance: f32,
    presentation_timestamp: Duration,
    decode_timestamp: Duration,
    duration: Duration,
    output_window: Range<Duration>,
    data: FrameData,
    new_codec_configuration: Option<Box<[u8]>>,
    alpha_data: Option<Box<[u8]>>,
}

impl CodedFrame {
    pub fn new(
        codec_id: CodecID,
        presentation_timestamp: Duration,
        decode_timestamp: Duration,
        duration: Duration,
        flags: FrameFlags,
        data: Box<[u8]>,
        new_codec_configuration: Option<Box<[u8]>>,
    ) -> Self {
        Self {
            codec_id,
            flags,
            maximum_scene_luminance: 0.0,
            presentation_timestamp,
            decode_timestamp,
            duration,
            output_window: Duration::zero()..Duration::max(),
            data: FrameData::Bytes(data),
            new_codec_configuration,
            alpha_data: None,
        }
    }

    // The copy has no alpha data.
    pub fn with_data(&self, data: Box<[u8]>, new_codec_configuration: Option<Box<[u8]>>) -> CodedFrame {
        let mut frame = CodedFrame::new(
            self.codec_id,
            self.presentation_timestamp,
            self.decode_timestamp,
            self.duration,
            self.flags,
            data,
            new_codec_configuration,
        );
        frame.output_window = self.output_window.clone();
        frame.maximum_scene_luminance = self.maximum_scene_luminance;
        frame
    }

    pub fn codec_id(&self) -> CodecID {
        self.codec_id
    }

    pub fn presentation_timestamp(&self) -> Duration {
        self.presentation_timestamp
    }

    pub fn decode_timestamp(&self) -> Duration {
        self.decode_timestamp
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn set_duration(&mut self, duration: Duration) {
        self.duration = duration;
    }

    pub fn offset_timestamps(&mut self, offset: Duration) {
        self.presentation_timestamp += offset;
        self.decode_timestamp += offset;
    }

    pub fn constrain_output(&mut self, window: Range<Duration>) {
        self.output_window.start = self.output_window.start.max(window.start);
        self.output_window.end = self.output_window.end.min(window.end).max(self.output_window.start);
    }

    pub fn output_window_end(&self) -> Duration {
        self.output_window.end
    }

    pub fn presented_start_timestamp(&self) -> Duration {
        self.presentation_timestamp
            .clamp(self.output_window.start, self.output_window.end)
    }

    pub fn presented_end_timestamp(&self) -> Duration {
        (self.presentation_timestamp + self.duration).clamp(self.output_window.start, self.output_window.end)
    }

    pub fn presented_duration(&self) -> Duration {
        self.presented_end_timestamp() - self.presented_start_timestamp()
    }

    pub fn flags(&self) -> FrameFlags {
        self.flags
    }

    // The brightest light in the frame's scene in cd/m², where the container carries it apart from the bitstream.
    pub fn maximum_scene_luminance(&self) -> Option<f32> {
        if self.maximum_scene_luminance > 0.0 {
            return Some(self.maximum_scene_luminance);
        }
        None
    }

    pub fn set_maximum_scene_luminance(&mut self, luminance: Option<f32>) {
        self.maximum_scene_luminance = luminance.unwrap_or(0.0);
    }

    // The alpha of the frame's picture, coded as a separate frame that the container carries beside this one.
    pub fn alpha_data(&self) -> Option<&[u8]> {
        self.alpha_data.as_deref()
    }

    pub fn set_alpha_data(&mut self, alpha_data: Box<[u8]>) {
        self.alpha_data = (!alpha_data.is_empty()).then_some(alpha_data);
    }

    pub fn is_keyframe(&self) -> bool {
        has_flag(self.flags, FrameFlags::Keyframe)
    }

    // A frame whose picture is in a frame's storage has no bytes.
    pub fn data(&self) -> &[u8] {
        match &self.data {
            FrameData::Bytes(bytes) => bytes,
            FrameData::Picture(_) => &[],
        }
    }

    pub fn new_codec_configuration(&self) -> Option<&[u8]> {
        self.new_codec_configuration.as_deref()
    }

    pub fn set_new_codec_configuration(&mut self, new_codec_configuration: Box<[u8]>) {
        self.new_codec_configuration = Some(new_codec_configuration);
    }

    // A picture that is already in a frame's storage, for a decoder to hand out as it is.
    pub fn picture_storage(&self) -> Option<&Arc<VideoFrameStorage>> {
        match &self.data {
            FrameData::Bytes(_) => None,
            FrameData::Picture(picture_storage) => Some(picture_storage),
        }
    }

    // The picture takes the place of the frame's bytes.
    pub fn set_picture_storage(&mut self, picture_storage: Arc<VideoFrameStorage>) {
        self.data = FrameData::Picture(picture_storage);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> CodedFrame {
        let mut frame = CodedFrame::new(
            CodecID::VP9,
            Duration::from_milliseconds(40),
            Duration::from_milliseconds(20),
            Duration::from_milliseconds(10),
            FrameFlags::Keyframe,
            Box::new([1, 2, 3]),
            Some(Box::new([4])),
        );
        frame.constrain_output(Duration::from_milliseconds(42)..Duration::from_milliseconds(49));
        frame.set_maximum_scene_luminance(Some(400.0));
        frame.set_alpha_data(Box::new([9, 9]));
        frame
    }

    #[test]
    fn narrowing_the_output_window_preserves_coded_timestamps() {
        let mut frame = frame();
        frame.constrain_output(Duration::from_milliseconds(41)..Duration::from_milliseconds(47));
        assert_eq!(frame.presentation_timestamp(), Duration::from_milliseconds(40));
        assert_eq!(frame.duration(), Duration::from_milliseconds(10));
        assert_eq!(frame.presented_start_timestamp(), Duration::from_milliseconds(42));
        assert_eq!(frame.presented_end_timestamp(), Duration::from_milliseconds(47));
        assert_eq!(frame.presented_duration(), Duration::from_milliseconds(5));
    }

    #[test]
    fn a_clone_carries_every_field() {
        let original = frame();
        let copy = original.clone();
        assert_eq!(copy.codec_id(), CodecID::VP9);
        assert_eq!(copy.presentation_timestamp(), Duration::from_milliseconds(40));
        assert_eq!(copy.decode_timestamp(), Duration::from_milliseconds(20));
        assert_eq!(copy.duration(), Duration::from_milliseconds(10));
        assert_eq!(copy.presented_start_timestamp(), Duration::from_milliseconds(42));
        assert_eq!(copy.presented_end_timestamp(), Duration::from_milliseconds(49));
        assert!(copy.is_keyframe());
        assert_eq!(copy.maximum_scene_luminance(), Some(400.0));
        assert_eq!(copy.data(), [1, 2, 3]);
        assert_eq!(copy.new_codec_configuration(), Some(&[4u8][..]));
        assert_eq!(copy.alpha_data(), Some(&[9u8, 9][..]));
        assert_eq!(original.data(), copy.data());
    }

    #[test]
    fn a_frame_with_other_data_has_no_alpha_data() {
        let copy = frame().with_data(Box::new([7]), None);
        assert_eq!(copy.data(), [7]);
        assert_eq!(copy.new_codec_configuration(), None);
        assert_eq!(copy.alpha_data(), None);
        assert_eq!(copy.presented_start_timestamp(), Duration::from_milliseconds(42));
        assert_eq!(copy.maximum_scene_luminance(), Some(400.0));
    }

    #[test]
    fn an_empty_configuration_is_still_a_configuration() {
        let mut frame = CodedFrame::new(
            CodecID::H264,
            Duration::zero(),
            Duration::zero(),
            Duration::zero(),
            FrameFlags::None,
            Box::default(),
            None,
        );
        assert_eq!(frame.new_codec_configuration(), None);
        assert_eq!(frame.maximum_scene_luminance(), None);
        frame.set_new_codec_configuration(Box::default());
        assert_eq!(frame.new_codec_configuration(), Some(&[][..]));
        assert_eq!(frame.clone().new_codec_configuration(), Some(&[][..]));
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::paired_video_decoders::PairedVideoDecoders;
use ak::time::Duration;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codecs::{vp8, vp9};
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::gfx::AlphaType;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback, VideoDecoder};
use libmedia_rust::video_frame::VideoFrame;
use std::sync::Arc;

// Decodes a stream whose frames carry the alpha of their pictures as CodedFrame::alpha_data(), with a second decoder
// for the alpha.
pub struct SeparateAlphaVideoDecoder {
    decoders: PairedVideoDecoders,
    configuration_awaiting_alpha: Option<Box<[u8]>>,
}

impl SeparateAlphaVideoDecoder {
    pub fn new(color_decoder: Box<dyn VideoDecoder>, alpha_decoder: Box<dyn VideoDecoder>) -> Self {
        Self {
            decoders: PairedVideoDecoders::new(color_decoder, alpha_decoder),
            configuration_awaiting_alpha: None,
        }
    }
}

fn starts_with_keyframe(codec_id: CodecID, frame_data: &[u8]) -> bool {
    match codec_id {
        CodecID::VP8 => vp8::parse_keyframe_header(frame_data).is_some(),
        CodecID::VP9 => vp9::starts_with_keyframe(frame_data),
        _ => true,
    }
}

impl VideoDecoder for SeparateAlphaVideoDecoder {
    fn set_storage_freed_callback(&mut self, callback: Option<StorageFreedCallback>) {
        self.decoders.set_storage_freed_callback(callback);
    }

    fn set_decode_completed_callback(&mut self, callback: Option<DecodeCompletedCallback>) {
        self.decoders.set_decode_completed_callback(callback);
    }

    fn has_any_decode_in_progress(&self) -> bool {
        self.decoders.has_any_decode_in_progress()
    }

    fn receive_coded_data(&mut self, coded_frame: &CodedFrame, intent: DecodeIntent) -> DecoderErrorOr<()> {
        // A configuration that comes with a frame without alpha is kept for the next frame that has some.
        if let Some(configuration) = coded_frame.new_codec_configuration() {
            let mut configuration_awaiting_alpha = Vec::new();
            libmedia_rust::decoder_try_alloc!(configuration_awaiting_alpha.try_reserve_exact(configuration.len()));
            configuration_awaiting_alpha.extend_from_slice(configuration);
            self.configuration_awaiting_alpha = Some(configuration_awaiting_alpha.into_boxed_slice());
        }

        let Some(alpha_data) = coded_frame.alpha_data() else {
            return self.decoders.receive_coded_data(coded_frame, None, intent);
        };

        if coded_frame.is_keyframe() && !starts_with_keyframe(coded_frame.codec_id(), alpha_data) {
            return Err(DecoderError::corrupted("A keyframe has alpha that is not a keyframe"));
        }

        let mut alpha_configuration = None;
        if let Some(configuration_awaiting_alpha) = &self.configuration_awaiting_alpha {
            let mut configuration = Vec::new();
            libmedia_rust::decoder_try_alloc!(configuration.try_reserve_exact(configuration_awaiting_alpha.len()));
            configuration.extend_from_slice(configuration_awaiting_alpha);
            alpha_configuration = Some(configuration.into_boxed_slice());
        }
        let mut alpha_frame_data = Vec::new();
        libmedia_rust::decoder_try_alloc!(alpha_frame_data.try_reserve_exact(alpha_data.len()));
        alpha_frame_data.extend_from_slice(alpha_data);
        let alpha_frame = coded_frame.with_data(alpha_frame_data.into_boxed_slice(), alpha_configuration);
        self.decoders
            .receive_coded_data(coded_frame, Some(&alpha_frame), intent)?;
        self.configuration_awaiting_alpha = None;
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        self.decoders.signal_end_of_stream();
    }

    fn take_next_output(
        &mut self,
        container_color_metadata: &ColorMetadata,
        target: Option<Duration>,
    ) -> DecoderErrorOr<Arc<VideoFrame>> {
        let output = self.decoders.take_next_output(container_color_metadata, target)?;
        let Some(alpha) = output.alpha else {
            return Ok(output.color);
        };
        match output.color.with_alpha_from(&alpha, AlphaType::Unpremultiplied) {
            Ok(frame_with_alpha) => Ok(frame_with_alpha),
            Err(error) => Err(DecoderError::format(
                DecoderErrorCategory::Corrupted,
                format_args!("A picture cannot take the alpha decoded for it: {error}"),
            )),
        }
    }

    fn flush(&mut self) {
        self.decoders.flush();
    }

    fn name(&self) -> String {
        // Both are made from one registration, but VideoToolbox names each session by whether the hardware decodes it.
        let color_decoder_name = self.decoders.color_decoder().name();
        let alpha_decoder_name = self.decoders.alpha_decoder().name();
        if color_decoder_name == alpha_decoder_name {
            return format!("{color_decoder_name} with alpha");
        }
        format!("{color_decoder_name} with alpha from {alpha_decoder_name}")
    }
}

#[cfg(test)]
mod tests;

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::create_audio_decoder;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::audio_decoder_registry::CreatedAudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{ParsedCodec, parsed_codec_for_coded_frame};
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::decoder_selection::AudioDecoderSelection;
use libmedia_rust::track::Track;

pub(crate) struct AudioDecoderSequence {
    pub(crate) decoder: Option<Box<dyn AudioDecoder>>,
    decoder_codec_id: CodecID,
    codec: ParsedCodec,
    decoder_selection: AudioDecoderSelection,
    failed_decoder_selection: AudioDecoderSelection,
    pending_frame: Option<CodedFrame>,
    replacement_decoder: Option<CreatedAudioDecoder>,
}

impl AudioDecoderSequence {
    pub(crate) fn new() -> Self {
        Self {
            decoder: None,
            decoder_codec_id: CodecID::Unknown,
            codec: ParsedCodec::new(CodecID::Unknown),
            decoder_selection: AudioDecoderSelection::default(),
            failed_decoder_selection: AudioDecoderSelection::default(),
            pending_frame: None,
            replacement_decoder: None,
        }
    }

    pub(crate) fn codec(&self) -> ParsedCodec {
        self.codec
    }

    pub(crate) fn is_draining(&self) -> bool {
        self.pending_frame.is_some()
    }

    pub(crate) fn cancel_replacement(&mut self) {
        if self.pending_frame.take().is_some() {
            // The demuxer must resend the cancelled frame's configuration on the next seek.
            self.decoder = None;
            self.replacement_decoder = None;
        }
    }

    fn replace_decoder_once_drained(&mut self, frame: &CodedFrame, replacement: Option<CreatedAudioDecoder>) {
        self.pending_frame = Some(frame.clone());
        self.replacement_decoder = replacement;
        self.decoder.as_mut().unwrap().signal_end_of_stream();
    }

    fn receive_into_decoder(
        &mut self,
        frame: &CodedFrame,
        on_fallback: impl FnOnce(String, &DecoderError),
    ) -> DecoderErrorOr<()> {
        let receive_result = self.decoder.as_mut().unwrap().receive_coded_data(frame);

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            on_fallback(self.decoder.as_ref().unwrap().name(), error);
            self.failed_decoder_selection = self.decoder_selection;
            self.replace_decoder_once_drained(frame, None);
            return Ok(());
        }

        if let Err(error) = &receive_result
            && error.category() == DecoderErrorCategory::EndOfStream
        {
            ak::dbgln!(
                "AudioDecoderSequence: Decoder refused a frame at {} after reaching EOS",
                frame.presentation_timestamp()
            );
            return Ok(());
        }

        receive_result
    }

    fn create_decoder_for_frame(
        &self,
        track: &Track,
        frame: &CodedFrame,
        after: AudioDecoderSelection,
    ) -> DecoderErrorOr<CreatedAudioDecoder> {
        let Some(codec_initialization_data) = frame.new_codec_configuration() else {
            return Err(DecoderError::with_description(
                DecoderErrorCategory::Corrupted,
                "Coded frame starting a decode sequence carries no codec configuration",
            ));
        };
        create_audio_decoder(
            &self.codec,
            &track.audio_data().sample_specification,
            codec_initialization_data,
            after,
        )
    }

    fn install_decoder(&mut self, created_decoder: CreatedAudioDecoder, frame: &CodedFrame) {
        self.decoder = Some(created_decoder.decoder);
        self.decoder_selection = created_decoder.selection;
        self.decoder_codec_id = frame.codec_id();
    }

    pub(crate) fn receive_coded_frame(
        &mut self,
        track: &Track,
        frame: &CodedFrame,
        on_fallback: impl FnOnce(String, &DecoderError),
    ) -> DecoderErrorOr<()> {
        assert!(self.pending_frame.is_none());
        if frame.new_codec_configuration().is_some() {
            self.codec = parsed_codec_for_coded_frame(frame, track.parsed_codec());
        }
        if self.decoder.is_none() {
            let after = std::mem::take(&mut self.failed_decoder_selection);
            let created_decoder = self.create_decoder_for_frame(track, frame, after)?;
            self.install_decoder(created_decoder, frame);
            return self.receive_into_decoder(frame, on_fallback);
        }

        let codec_changed = self.decoder_codec_id != frame.codec_id();
        if codec_changed && frame.new_codec_configuration().is_none() {
            self.replace_decoder_once_drained(frame, None);
            return Ok(());
        }
        if frame.new_codec_configuration().is_some() {
            // A previously unsuitable decoder may handle the new configuration.
            let replacement_or_error = self.create_decoder_for_frame(track, frame, AudioDecoderSelection::default());
            if replacement_or_error.is_err() && !codec_changed {
                return self.receive_into_decoder(frame, on_fallback);
            }
            let replacement = replacement_or_error?;
            if codec_changed || replacement.selection != self.decoder_selection {
                self.replace_decoder_once_drained(frame, Some(replacement));
                return Ok(());
            }
        }
        self.receive_into_decoder(frame, on_fallback)
    }

    pub(crate) fn replace_drained_decoder(
        &mut self,
        track: &Track,
        on_fallback: impl FnOnce(String, &DecoderError),
    ) -> DecoderErrorOr<bool> {
        let Some(frame) = self.pending_frame.take() else {
            return Ok(false);
        };
        let mut replacement = self.replacement_decoder.take();
        self.decoder = None;
        if replacement.is_none() {
            if frame.new_codec_configuration().is_none() {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::NeedsResubmission,
                    "The frame awaiting a new decoder carries no codec configuration",
                ));
            }
            let after = std::mem::take(&mut self.failed_decoder_selection);
            replacement = Some(self.create_decoder_for_frame(track, &frame, after)?);
        }
        self.install_decoder(replacement.unwrap(), &frame);
        self.receive_into_decoder(&frame, on_fallback)?;
        Ok(true)
    }
}

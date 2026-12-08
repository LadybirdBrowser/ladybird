/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_decoder::AudioDecoder;
use crate::codec_id::CodecID;
use crate::decoder_capabilities::{CodecQuery, DecoderCapabilities, DecoderCapabilitiesFunction};
use crate::decoder_error::DecoderErrorOr;
use crate::decoder_selection::AudioDecoderSelection;
use libaudio_rust::sample_specification::SampleSpecification;

pub type AudioDecoderFactory = fn(CodecID, &SampleSpecification, &[u8]) -> DecoderErrorOr<Box<dyn AudioDecoder>>;

// A decoder that is registered as an object.
pub trait AudioDecoderRegistrationObject: Sync {
    fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities>;
    fn create(
        &self,
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>>;
}

#[derive(Clone, Copy)]
pub enum AudioDecoderRegistration {
    Functions {
        capabilities: DecoderCapabilitiesFunction,
        create: AudioDecoderFactory,
    },
    Object(&'static dyn AudioDecoderRegistrationObject),
}

impl AudioDecoderRegistration {
    pub fn capabilities(&self, codec: &CodecQuery<'_>) -> Option<DecoderCapabilities> {
        match self {
            Self::Functions { capabilities, .. } => capabilities(codec.codec()),
            Self::Object(registration) => registration.capabilities(codec),
        }
    }

    pub fn create(
        &self,
        codec_id: CodecID,
        sample_specification: &SampleSpecification,
        codec_initialization_data: &[u8],
    ) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
        match self {
            Self::Functions { create, .. } => create(codec_id, sample_specification, codec_initialization_data),
            Self::Object(registration) => {
                registration.create(codec_id, sample_specification, codec_initialization_data)
            }
        }
    }
}

pub struct CreatedAudioDecoder {
    pub decoder: Box<dyn AudioDecoder>,
    pub selection: AudioDecoderSelection,
}

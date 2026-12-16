/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::ParsedCodec;
use crate::codecs::aac;
use crate::container_id::{ContainerID, ContainerMimeType};
use crate::decoder_capabilities::DecoderCapabilities;
use ak::parse_ascii_digits;
use libipc_rust::wire::{Decode, Encode};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub struct MimeTypeView<'a> {
    pub r#type: &'a str,
    pub subtype: &'a str,
    pub parameters: &'a HashMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum MediaSupport {
    NotSupported,
    Maybe,
    Probably,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct MediaSupportInfo {
    pub support: MediaSupport,
    pub capabilities: DecoderCapabilities,
}

impl Default for MediaSupportInfo {
    fn default() -> Self {
        Self {
            support: MediaSupport::NotSupported,
            capabilities: DecoderCapabilities::default(),
        }
    }
}

// A WAVE container's codecs parameter is a format tag in hexadecimal rather than an RFC 6381 string, specifying the
// PCM format.
pub fn wave_codec_from_codec_parameter(codec_parameter: &str) -> Option<CodecID> {
    let format_tag = parse_ascii_digits::<u16>(codec_parameter.as_bytes(), 16)?;

    match format_tag {
        0x0001 => Some(CodecID::S16LE),
        0x0003 => Some(CodecID::F32LE),
        0x0006 => Some(CodecID::ALaw),
        0x0007 => Some(CodecID::MuLaw),
        _ => None,
    }
}

// A container whose MIME type names its only codec needs no codecs parameter to be identified.
pub fn codec_implied_by_file_container(mime_type: ContainerMimeType) -> Option<ParsedCodec> {
    match mime_type.container_id {
        ContainerID::AAC => {
            // The audio/aac registration covers AAC up to the HE-AAC v2 profile.
            Some(ParsedCodec::from_aac(aac::Parameters {
                object_type_indication: aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION,
                audio_object_type: Some(aac::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE),
            }))
        }
        ContainerID::FLAC => Some(ParsedCodec::new(CodecID::FLAC)),
        ContainerID::MPEGAudio
        | ContainerID::ISOBMFF
        | ContainerID::Matroska
        | ContainerID::Ogg
        | ContainerID::WAV
        | ContainerID::WebM => None,
    }
}

#[cfg(test)]
mod tests;

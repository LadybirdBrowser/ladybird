/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::decoder_capabilities;
use ak::character_types::is_ascii_space;
use libmedia_rust::codec_parameters::{ParsedCodec, parse_codec_parameters_string};
use libmedia_rust::container_id::{ContainerID, container_mime_type_from_mime_type};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::demuxer_registry::{is_codec_supported_in_file_container, is_supported_file_container};
use libmedia_rust::media_support::{
    MediaSupport, MediaSupportInfo, MimeTypeView, codec_implied_by_file_container, wave_codec_from_codec_parameter,
};

pub(crate) fn trim_whitespace(string: &str) -> &str {
    string.trim_matches(|character: char| is_ascii_space(character))
}

pub fn file_media_support(mime_type: &MimeTypeView<'_>) -> MediaSupportInfo {
    let container = container_mime_type_from_mime_type(mime_type.r#type, mime_type.subtype);
    let Some(container) = container.filter(|container| is_supported_file_container(*container)) else {
        return MediaSupportInfo::default();
    };

    // https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
    // "Generally, a user agent should never return "probably" for a type that allows the codecs parameter if that
    //  parameter is not present."
    let implied_codec = codec_implied_by_file_container(container);
    let Some(codecs) = mime_type.parameters.get("codecs") else {
        let Some(implied_codec) = implied_codec else {
            return MediaSupportInfo {
                support: MediaSupport::Maybe,
                ..MediaSupportInfo::default()
            };
        };

        let Some(capabilities) = decoder_capabilities(&implied_codec) else {
            return MediaSupportInfo::default();
        };
        return MediaSupportInfo {
            support: MediaSupport::Probably,
            capabilities,
        };
    };

    if implied_codec.is_some() {
        return MediaSupportInfo::default();
    }

    let mut codec_strings: Vec<&str> = Vec::new();
    if !codecs.is_empty() {
        codec_strings = codecs.split(',').collect();
    }
    if codec_strings.is_empty() {
        return MediaSupportInfo::default();
    }

    if container.container_id == ContainerID::WAV {
        if codec_strings.len() != 1 {
            return MediaSupportInfo::default();
        }
        let Some(codec_id) = wave_codec_from_codec_parameter(trim_whitespace(codec_strings[0])) else {
            return MediaSupportInfo::default();
        };
        let Some(capabilities) = decoder_capabilities(&ParsedCodec::new(codec_id)) else {
            return MediaSupportInfo::default();
        };
        return MediaSupportInfo {
            support: MediaSupport::Probably,
            capabilities,
        };
    }

    let mut info = MediaSupportInfo {
        support: MediaSupport::Probably,
        capabilities: DecoderCapabilities {
            smooth: true,
            power_efficient: true,
        },
    };
    for codec_string in codec_strings {
        let codec = parse_codec_parameters_string(trim_whitespace(codec_string));
        let Some(codec) = codec.filter(|codec| is_codec_supported_in_file_container(container, codec.codec_id()))
        else {
            return MediaSupportInfo::default();
        };

        let Some(capabilities) = decoder_capabilities(&codec) else {
            return MediaSupportInfo::default();
        };

        info.capabilities.smooth &= capabilities.smooth;
        info.capabilities.power_efficient &= capabilities.power_efficient;
        if !codec.is_fully_specified() {
            info.support = MediaSupport::Maybe;
        }
    }
    info
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;

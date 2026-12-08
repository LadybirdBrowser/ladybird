/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

mod buffered_ranges;
mod codec_parameters;

const fn mime_type(container_id: ContainerID, media_type: ContainerMediaType) -> ContainerMimeType {
    ContainerMimeType {
        container_id,
        media_type,
    }
}

#[test]
fn supported_file_containers() {
    for container in [
        mime_type(ContainerID::ISOBMFF, ContainerMediaType::Audio),
        mime_type(ContainerID::ISOBMFF, ContainerMediaType::Video),
        mime_type(ContainerID::Matroska, ContainerMediaType::Audio),
        mime_type(ContainerID::Matroska, ContainerMediaType::Video),
        mime_type(ContainerID::WebM, ContainerMediaType::Audio),
        mime_type(ContainerID::WebM, ContainerMediaType::Video),
        mime_type(ContainerID::Ogg, ContainerMediaType::Audio),
        mime_type(ContainerID::Ogg, ContainerMediaType::Video),
        mime_type(ContainerID::Ogg, ContainerMediaType::Application),
        mime_type(ContainerID::MPEGAudio, ContainerMediaType::Audio),
        mime_type(ContainerID::FLAC, ContainerMediaType::Audio),
        mime_type(ContainerID::WAV, ContainerMediaType::Audio),
    ] {
        assert!(is_supported_file_container(container));
    }

    assert!(!is_supported_file_container(mime_type(
        ContainerID::ISOBMFF,
        ContainerMediaType::Application
    )));
    assert!(!is_supported_file_container(mime_type(
        ContainerID::Matroska,
        ContainerMediaType::Application
    )));
    assert!(!is_supported_file_container(mime_type(
        ContainerID::WAV,
        ContainerMediaType::Video
    )));
}

#[test]
fn supported_file_container_codecs() {
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::ISOBMFF, ContainerMediaType::Video),
        CodecID::H264
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::ISOBMFF, ContainerMediaType::Video),
        CodecID::AAC
    ));
    assert!(!is_codec_supported_in_file_container(
        mime_type(ContainerID::ISOBMFF, ContainerMediaType::Video),
        CodecID::Theora
    ));

    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::WebM, ContainerMediaType::Video),
        CodecID::VP9
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::WebM, ContainerMediaType::Video),
        CodecID::Opus
    ));
    assert!(!is_codec_supported_in_file_container(
        mime_type(ContainerID::WebM, ContainerMediaType::Video),
        CodecID::H264
    ));
    assert!(!is_codec_supported_in_file_container(
        mime_type(ContainerID::WebM, ContainerMediaType::Audio),
        CodecID::VP9
    ));

    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Matroska, ContainerMediaType::Video),
        CodecID::H264
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Matroska, ContainerMediaType::Video),
        CodecID::AAC
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Matroska, ContainerMediaType::Audio),
        CodecID::FLAC
    ));

    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Ogg, ContainerMediaType::Video),
        CodecID::Theora
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Ogg, ContainerMediaType::Audio),
        CodecID::Vorbis
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::Ogg, ContainerMediaType::Application),
        CodecID::Opus
    ));
    assert!(!is_codec_supported_in_file_container(
        mime_type(ContainerID::Ogg, ContainerMediaType::Video),
        CodecID::H264
    ));

    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::MPEGAudio, ContainerMediaType::Audio),
        CodecID::MP3
    ));
    assert!(!is_codec_supported_in_file_container(
        mime_type(ContainerID::MPEGAudio, ContainerMediaType::Audio),
        CodecID::AAC
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::FLAC, ContainerMediaType::Audio),
        CodecID::FLAC
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::WAV, ContainerMediaType::Audio),
        CodecID::S16LE
    ));
    assert!(is_codec_supported_in_file_container(
        mime_type(ContainerID::WAV, ContainerMediaType::Audio),
        CodecID::MuLaw
    ));
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::container_id::ContainerMediaType;
use libipc_rust::wire::{DecodeError, Decoder, Encoder};

fn decode(bytes: &[u8]) -> Result<MediaSupportInfo, DecodeError> {
    let mut decoder = Decoder::new(bytes, []);
    let value = decoder.decode()?;
    assert!(decoder.is_at_end());
    Ok(value)
}

#[test]
fn media_support_info_goes_as_its_support_and_capabilities() {
    let info = MediaSupportInfo {
        support: MediaSupport::Probably,
        capabilities: DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        },
    };
    let expected = [2u8, 1, 0];
    let mut encoder = Encoder::new();
    encoder.encode(&info).unwrap();
    assert_eq!(encoder.finish().0, expected);
    assert_eq!(decode(&expected), Ok(info));

    let expected = [0u8, 0, 0];
    let mut encoder = Encoder::new();
    encoder.encode(&MediaSupportInfo::default()).unwrap();
    assert_eq!(encoder.finish().0, expected);
    assert_eq!(decode(&expected), Ok(MediaSupportInfo::default()));

    assert_eq!(
        decode(&[1, 0, 1]),
        Ok(MediaSupportInfo {
            support: MediaSupport::Maybe,
            capabilities: DecoderCapabilities {
                smooth: false,
                power_efficient: true,
            },
        })
    );
}

#[test]
fn media_support_info_with_an_invalid_support_value_is_refused() {
    assert_eq!(decode(&[3, 1, 1]), Err(DecodeError::InvalidValue("MediaSupport")));
}

#[test]
fn media_support_values_go_as_their_byte() {
    let values = [MediaSupport::NotSupported, MediaSupport::Maybe, MediaSupport::Probably];
    for (byte, value) in (0u8..).zip(values) {
        let mut encoder = Encoder::new();
        encoder.encode(&value).unwrap();
        assert_eq!(encoder.finish().0, [byte]);
        assert_eq!(Decoder::new(&[byte], []).decode::<MediaSupport>(), Ok(value));
    }
    for byte in 3..=u8::MAX {
        assert_eq!(
            Decoder::new(&[byte], []).decode::<MediaSupport>(),
            Err(DecodeError::InvalidValue("MediaSupport"))
        );
    }
}

#[test]
fn media_support_info_with_invalid_capabilities_is_refused() {
    assert_eq!(decode(&[2, 2, 1]), Err(DecodeError::InvalidBoolean(2)));
    assert_eq!(decode(&[2, 1]), Err(DecodeError::UnexpectedEnd));
}

#[test]
fn wave_codecs_parameters_are_format_tags_in_hexadecimal() {
    assert_eq!(wave_codec_from_codec_parameter("1"), Some(CodecID::S16LE));
    assert_eq!(wave_codec_from_codec_parameter("0001"), Some(CodecID::S16LE));
    assert_eq!(wave_codec_from_codec_parameter("3"), Some(CodecID::F32LE));
    assert_eq!(wave_codec_from_codec_parameter("6"), Some(CodecID::ALaw));
    assert_eq!(wave_codec_from_codec_parameter("7"), Some(CodecID::MuLaw));

    for codec_parameter in ["", "2", "fffe", "0x1", "xyz", "1,3", " 1", "+1", "-1", "10001"] {
        assert_eq!(wave_codec_from_codec_parameter(codec_parameter), None);
    }
}

#[test]
fn only_aac_and_flac_files_imply_their_codec() {
    let mime_type = |container_id| ContainerMimeType {
        container_id,
        media_type: ContainerMediaType::Audio,
    };
    assert_eq!(
        codec_implied_by_file_container(mime_type(ContainerID::AAC)),
        Some(ParsedCodec::from_aac(aac::Parameters {
            object_type_indication: 0x40,
            audio_object_type: Some(29),
        }))
    );
    assert_eq!(
        codec_implied_by_file_container(mime_type(ContainerID::FLAC)),
        Some(ParsedCodec::new(CodecID::FLAC))
    );
    for container_id in [
        ContainerID::MPEGAudio,
        ContainerID::ISOBMFF,
        ContainerID::Matroska,
        ContainerID::Ogg,
        ContainerID::WAV,
        ContainerID::WebM,
    ] {
        assert_eq!(codec_implied_by_file_container(mime_type(container_id)), None);
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2023, Stephan Vedder <stephan.vedder@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::track_type::TrackType;
use libipc_rust::wire::{Decode, Encode};
use std::fmt;

#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum CodecID {
    Unknown,
    // On2 / Google
    VP8,
    VP9,
    // MPEG
    H264,
    H265,
    MP3,
    AAC,
    // AOMedia
    AV1,
    // Xiph
    Theora,
    Vorbis,
    Opus,
    FLAC,
    // PCM
    U8,
    S16LE,
    S24LE,
    S32LE,
    F32LE,
    ALaw,
    MuLaw,
    // Uncompressed video
    RawYUV,
}

pub const ALL_CODEC_IDS: [CodecID; 19] = [
    CodecID::VP8,
    CodecID::VP9,
    CodecID::H264,
    CodecID::H265,
    CodecID::MP3,
    CodecID::AAC,
    CodecID::AV1,
    CodecID::Theora,
    CodecID::Vorbis,
    CodecID::Opus,
    CodecID::FLAC,
    CodecID::U8,
    CodecID::S16LE,
    CodecID::S24LE,
    CodecID::S32LE,
    CodecID::F32LE,
    CodecID::ALaw,
    CodecID::MuLaw,
    CodecID::RawYUV,
];

pub const fn track_type_from_codec_id(codec: CodecID) -> TrackType {
    match codec {
        CodecID::VP8
        | CodecID::VP9
        | CodecID::H264
        | CodecID::H265
        | CodecID::Theora
        | CodecID::AV1
        | CodecID::RawYUV => TrackType::Video,
        CodecID::MP3
        | CodecID::AAC
        | CodecID::Vorbis
        | CodecID::Opus
        | CodecID::FLAC
        | CodecID::U8
        | CodecID::S16LE
        | CodecID::S24LE
        | CodecID::S32LE
        | CodecID::F32LE
        | CodecID::ALaw
        | CodecID::MuLaw => TrackType::Audio,
        CodecID::Unknown => TrackType::Unknown,
    }
}

pub const fn codec_id_to_string(codec: CodecID) -> &'static str {
    match codec {
        CodecID::Unknown => "Unknown",
        CodecID::VP8 => "VP8",
        CodecID::VP9 => "VP9",
        CodecID::H264 => "H.264",
        CodecID::H265 => "H.265",
        CodecID::MP3 => "MP3",
        CodecID::AAC => "AAC",
        CodecID::AV1 => "AV1",
        CodecID::Theora => "Theora",
        CodecID::Vorbis => "Vorbis",
        CodecID::Opus => "Opus",
        CodecID::FLAC => "FLAC",
        CodecID::U8 => "unsigned 8-bit PCM",
        CodecID::S16LE => "signed 16-bit PCM",
        CodecID::S24LE => "signed 24-bit PCM",
        CodecID::S32LE => "signed 32-bit PCM",
        CodecID::F32LE => "32-bit float PCM",
        CodecID::ALaw => "A-law PCM",
        CodecID::MuLaw => "μ-law PCM",
        CodecID::RawYUV => "raw YUV",
    }
}

impl fmt::Display for CodecID {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.pad(codec_id_to_string(*self))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libipc_rust::wire::{Decoder, Encoder};

    #[test]
    fn codec_ids_go_as_their_byte() {
        let mut encoder = Encoder::new();
        encoder.encode(&CodecID::Unknown).unwrap();
        encoder.encode(&CodecID::H265).unwrap();
        encoder.encode(&CodecID::RawYUV).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, [0u8, 4, 19]);

        let mut decoder = Decoder::new(&bytes, []);
        assert_eq!(decoder.decode::<CodecID>(), Ok(CodecID::Unknown));
        assert_eq!(decoder.decode::<CodecID>(), Ok(CodecID::H265));
        assert_eq!(decoder.decode::<CodecID>(), Ok(CodecID::RawYUV));
    }

    #[test]
    fn codec_ids_that_name_no_codec_are_refused() {
        assert!(Decoder::new(&[20], []).decode::<CodecID>().is_err());
        assert!(Decoder::new(&[0xff], []).decode::<CodecID>().is_err());
    }

    #[test]
    fn codec_ids_are_formatted_by_name() {
        assert_eq!(format!("{}", CodecID::MuLaw), "μ-law PCM");
        assert_eq!(format!("{:>6}", CodecID::AV1), "   AV1");
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FourCC {
    value: u32,
}

impl FourCC {
    pub const fn from_characters(characters: &[u8; 4]) -> Self {
        Self {
            value: ((characters[0] as u32) << 24)
                | ((characters[1] as u32) << 16)
                | ((characters[2] as u32) << 8)
                | (characters[3] as u32),
        }
    }

    pub const fn from_value(value: u32) -> Self {
        Self { value }
    }

    pub const fn value(&self) -> u32 {
        self.value
    }
}

pub const FILE_TYPE_BOX: FourCC = FourCC::from_characters(b"ftyp");
pub const SEGMENT_TYPE_BOX: FourCC = FourCC::from_characters(b"styp");
pub const MEDIA_DATA_BOX: FourCC = FourCC::from_characters(b"mdat");
pub const FREE_SPACE_BOX: FourCC = FourCC::from_characters(b"free");
pub const SKIP_BOX: FourCC = FourCC::from_characters(b"skip");
pub const WIDE_ATOM: FourCC = FourCC::from_characters(b"wide");
pub const EXTENDED_TYPE_BOX: FourCC = FourCC::from_characters(b"uuid");
pub const PROGRESSIVE_DOWNLOAD_INFO_BOX: FourCC = FourCC::from_characters(b"pdin");
pub const SEGMENT_INDEX_BOX: FourCC = FourCC::from_characters(b"sidx");
pub const SUBSEGMENT_INDEX_BOX: FourCC = FourCC::from_characters(b"ssix");
pub const PRODUCER_REFERENCE_TIME_BOX: FourCC = FourCC::from_characters(b"prft");
pub const META_BOX: FourCC = FourCC::from_characters(b"meta");
pub const ADDITIONAL_METADATA_CONTAINER_BOX: FourCC = FourCC::from_characters(b"meco");
pub const MOVIE_FRAGMENT_RANDOM_ACCESS_BOX: FourCC = FourCC::from_characters(b"mfra");
pub const EVENT_MESSAGE_BOX: FourCC = FourCC::from_characters(b"emsg");
pub const BASE_LOCATION_BOX: FourCC = FourCC::from_characters(b"bloc");

pub const MOVIE_BOX: FourCC = FourCC::from_characters(b"moov");
pub const MOVIE_HEADER_BOX: FourCC = FourCC::from_characters(b"mvhd");
pub const TRACK_BOX: FourCC = FourCC::from_characters(b"trak");
pub const TRACK_HEADER_BOX: FourCC = FourCC::from_characters(b"tkhd");
pub const EDIT_BOX: FourCC = FourCC::from_characters(b"edts");
pub const EDIT_LIST_BOX: FourCC = FourCC::from_characters(b"elst");
pub const MEDIA_BOX: FourCC = FourCC::from_characters(b"mdia");
pub const MEDIA_HEADER_BOX: FourCC = FourCC::from_characters(b"mdhd");
pub const HANDLER_BOX: FourCC = FourCC::from_characters(b"hdlr");
pub const MEDIA_INFORMATION_BOX: FourCC = FourCC::from_characters(b"minf");
pub const DATA_INFORMATION_BOX: FourCC = FourCC::from_characters(b"dinf");
pub const DATA_REFERENCE_BOX: FourCC = FourCC::from_characters(b"dref");
pub const SAMPLE_TABLE_BOX: FourCC = FourCC::from_characters(b"stbl");
pub const SAMPLE_DESCRIPTION_BOX: FourCC = FourCC::from_characters(b"stsd");
pub const TIME_TO_SAMPLE_BOX: FourCC = FourCC::from_characters(b"stts");
pub const SAMPLE_TO_CHUNK_BOX: FourCC = FourCC::from_characters(b"stsc");
pub const SAMPLE_SIZE_BOX: FourCC = FourCC::from_characters(b"stsz");
pub const CHUNK_OFFSET_BOX: FourCC = FourCC::from_characters(b"stco");
pub const CHUNK_LARGE_OFFSET_BOX: FourCC = FourCC::from_characters(b"co64");

pub const MOVIE_EXTENDS_BOX: FourCC = FourCC::from_characters(b"mvex");
pub const MOVIE_EXTENDS_HEADER_BOX: FourCC = FourCC::from_characters(b"mehd");
pub const TRACK_EXTENDS_BOX: FourCC = FourCC::from_characters(b"trex");

pub const MOVIE_FRAGMENT_BOX: FourCC = FourCC::from_characters(b"moof");
pub const MOVIE_FRAGMENT_HEADER_BOX: FourCC = FourCC::from_characters(b"mfhd");
pub const TRACK_FRAGMENT_BOX: FourCC = FourCC::from_characters(b"traf");
pub const TRACK_FRAGMENT_HEADER_BOX: FourCC = FourCC::from_characters(b"tfhd");
pub const TRACK_FRAGMENT_DECODE_TIME_BOX: FourCC = FourCC::from_characters(b"tfdt");
pub const TRACK_RUN_BOX: FourCC = FourCC::from_characters(b"trun");

pub const fn is_top_level_box(r#type: FourCC) -> bool {
    matches!(
        r#type,
        FILE_TYPE_BOX
            | SEGMENT_TYPE_BOX
            | MEDIA_DATA_BOX
            | FREE_SPACE_BOX
            | SKIP_BOX
            | EXTENDED_TYPE_BOX
            | PROGRESSIVE_DOWNLOAD_INFO_BOX
            | SEGMENT_INDEX_BOX
            | SUBSEGMENT_INDEX_BOX
            | PRODUCER_REFERENCE_TIME_BOX
            | META_BOX
            | ADDITIONAL_METADATA_CONTAINER_BOX
            | MOVIE_FRAGMENT_RANDOM_ACCESS_BOX
            | EVENT_MESSAGE_BOX
            | BASE_LOCATION_BOX
            | MOVIE_BOX
            | MOVIE_FRAGMENT_BOX
    )
}

pub const VIDEO_HANDLER: FourCC = FourCC::from_characters(b"vide");
pub const AUDIO_HANDLER: FourCC = FourCC::from_characters(b"soun");
pub const TEXT_HANDLER: FourCC = FourCC::from_characters(b"text");
pub const SUBTITLE_HANDLER: FourCC = FourCC::from_characters(b"subt");
pub const METADATA_HANDLER: FourCC = FourCC::from_characters(b"meta");

pub const AV1_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"av01");
pub const AV1_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"av1C");
pub const AVC_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"avc1");
pub const AVC_INBAND_PARAMETERS_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"avc3");
pub const AVC_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"avcC");
pub const HEVC_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"hvc1");
pub const HEVC_INBAND_PARAMETERS_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"hev1");
pub const HEVC_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"hvcC");
pub const VP8_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"vp08");
pub const VP9_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"vp09");
pub const VP_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"vpcC");
pub const MPEG4_AUDIO_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"mp4a");
pub const ELEMENTARY_STREAM_DESCRIPTOR_BOX: FourCC = FourCC::from_characters(b"esds");
pub const OPUS_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"Opus");
pub const OPUS_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"dOps");
pub const FLAC_SAMPLE_ENTRY: FourCC = FourCC::from_characters(b"fLaC");
pub const FLAC_CONFIGURATION_BOX: FourCC = FourCC::from_characters(b"dfLa");

pub const COLOUR_INFORMATION_BOX: FourCC = FourCC::from_characters(b"colr");
pub const NCLX_COLOUR_TYPE: FourCC = FourCC::from_characters(b"nclx");
pub const MASTERING_DISPLAY_COLOUR_VOLUME_BOX: FourCC = FourCC::from_characters(b"mdcv");
pub const CONTENT_LIGHT_LEVEL_BOX: FourCC = FourCC::from_characters(b"clli");

impl fmt::Display for FourCC {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut characters = [0u8; 4];
        for (i, character) in characters.iter_mut().enumerate() {
            let byte = self.value().to_be_bytes()[i];
            *character = if (0x20..=0x7e).contains(&byte) { byte } else { b'.' };
        }
        formatter.pad(std::str::from_utf8(&characters).unwrap())
    }
}

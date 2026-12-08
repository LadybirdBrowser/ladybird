/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::{CodecID, track_type_from_codec_id};
use crate::container_id::{ContainerID, ContainerMediaType, ContainerMimeType};
use crate::containers::adts::adts_demuxer::ADTSDemuxer;
use crate::containers::flac::flac_demuxer::FLACDemuxer;
use crate::containers::isobmff::isobmff_demuxer::ISOBMFFDemuxer;
use crate::containers::matroska::matroska_demuxer::MatroskaDemuxer;
use crate::containers::mp3::mp3_demuxer::MP3Demuxer;
use crate::containers::ogg::ogg_demuxer::OggDemuxer;
use crate::containers::wav::wav_demuxer::WAVDemuxer;
use crate::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use crate::demuxer::Demuxer;
use crate::media_stream::MediaStream;
use crate::track_type::TrackType;
use std::sync::Arc;

pub type DemuxerFactory = fn(&Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>>;
pub type SupportsContainerMimeTypeFunction = fn(ContainerMimeType) -> bool;
pub type SupportsCodecInContainerFunction = fn(ContainerID, CodecID) -> bool;

pub struct DemuxerRegistration {
    pub create: DemuxerFactory,
    pub supports_container_mime_type: SupportsContainerMimeTypeFunction,
    pub supports_codec_in_container: SupportsCodecInContainerFunction,
}

const DEMUXERS_IN_PRIORITY_ORDER: [DemuxerRegistration; 7] = [
    DemuxerRegistration {
        create: ISOBMFFDemuxer::from_stream,
        supports_container_mime_type: ISOBMFFDemuxer::supports_container_mime_type,
        supports_codec_in_container: ISOBMFFDemuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: MatroskaDemuxer::from_stream,
        supports_container_mime_type: MatroskaDemuxer::supports_container_mime_type,
        supports_codec_in_container: MatroskaDemuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: WAVDemuxer::from_stream,
        supports_container_mime_type: WAVDemuxer::supports_container_mime_type,
        supports_codec_in_container: WAVDemuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: FLACDemuxer::from_stream,
        supports_container_mime_type: FLACDemuxer::supports_container_mime_type,
        supports_codec_in_container: FLACDemuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: OggDemuxer::from_stream,
        supports_container_mime_type: OggDemuxer::supports_container_mime_type,
        supports_codec_in_container: OggDemuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: MP3Demuxer::from_stream,
        supports_container_mime_type: MP3Demuxer::supports_container_mime_type,
        supports_codec_in_container: MP3Demuxer::supports_codec_in_container,
    },
    DemuxerRegistration {
        create: ADTSDemuxer::from_stream,
        supports_container_mime_type: ADTSDemuxer::supports_container_mime_type,
        supports_codec_in_container: ADTSDemuxer::supports_codec_in_container,
    },
];

pub fn is_supported_file_container(mime_type: ContainerMimeType) -> bool {
    DEMUXERS_IN_PRIORITY_ORDER
        .iter()
        .any(|registration| (registration.supports_container_mime_type)(mime_type))
}

pub fn is_codec_supported_in_file_container(mime_type: ContainerMimeType, codec_id: CodecID) -> bool {
    if mime_type.media_type == ContainerMediaType::Audio && track_type_from_codec_id(codec_id) != TrackType::Audio {
        return false;
    }

    DEMUXERS_IN_PRIORITY_ORDER.iter().any(|registration| {
        (registration.supports_container_mime_type)(mime_type)
            && (registration.supports_codec_in_container)(mime_type.container_id, codec_id)
    })
}

pub fn create_demuxer(stream: &Arc<dyn MediaStream>) -> DecoderErrorOr<Arc<dyn Demuxer>> {
    for registration in &DEMUXERS_IN_PRIORITY_ORDER {
        let demuxer_or_error = (registration.create)(stream);
        match demuxer_or_error {
            Ok(demuxer) => return Ok(demuxer),
            Err(error) => {
                if error.category() != DecoderErrorCategory::UnrecognizedFormat {
                    return Err(error);
                }
            }
        }
    }

    Err(DecoderError::with_description(
        DecoderErrorCategory::UnrecognizedFormat,
        "Could not find a demuxer for stream",
    ))
}

#[cfg(test)]
mod tests;

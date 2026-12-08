/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_parameters::ParsedCodec;
use crate::decoder_error::DecoderError;
use crate::demuxer_scan_state::DemuxerScanState;
use crate::track::Track;
use crate::video_frame_metadata::VideoFrameMetadata;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::{Decode, Encode};

// A decoder that turned out not to be able to decode a stream, and was replaced by the next one.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct DecoderFallback {
    pub decoder_name: String,
    pub error: DecoderError,
}

// Which decoder decodes a track, and the decoders that were replaced before it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct TrackDecodingDebugInfo {
    pub codec: Option<ParsedCodec>,
    pub decoder_name: Option<String>,
    pub fallbacks: Vec<DecoderFallback>,
    // A suspended track has released its decoder, and describes what it decodes again once it resumes.
    pub is_suspended: bool,
}

impl TrackDecodingDebugInfo {
    // Only the latest fallbacks are kept.
    pub fn record_fallback(&mut self, decoder_name: String, error: DecoderError) {
        const MAXIMUM_RECORDED_FALLBACKS: usize = 8;
        if self.fallbacks.len() == MAXIMUM_RECORDED_FALLBACKS {
            self.fallbacks.remove(0);
        }
        self.fallbacks.push(DecoderFallback { decoder_name, error });
    }
}

#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub struct VideoFrameDebugInfo {
    pub metadata: VideoFrameMetadata,
    // The surface the frame was decoded into, as it describes itself. Empty if the frame is in shared memory.
    pub surface_format: Option<String>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub struct VideoTrackDebugInfo {
    pub track: Track,
    pub decoding: TrackDecodingDebugInfo,
    // The last frame that was decoded, until a seek.
    pub last_frame: Option<VideoFrameDebugInfo>,
}

#[derive(Clone, Debug, Encode, Decode)]
pub struct AudioTrackDebugInfo {
    pub track: Track,
    pub decoding: TrackDecodingDebugInfo,
    // The format that the decoder outputs, before it is converted for the audio output.
    pub decoded_sample_specification: Option<SampleSpecification>,
}

// A demuxer's tracks, which share its buffered ranges.
#[derive(Clone, Debug, Default, Encode, Decode)]
pub struct DemuxerDebugInfo {
    pub name: String,
    pub scan_state: DemuxerScanState,
    pub video_tracks: Vec<VideoTrackDebugInfo>,
    pub audio_tracks: Vec<AudioTrackDebugInfo>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct AudioOutputDebugInfo {
    // The stream that the audio plays through, once it has been opened.
    pub stream_name: Option<String>,
    pub stream_sample_specification: Option<SampleSpecification>,
    // Set if the audio output could not be opened, and the audio is not played.
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Encode, Decode)]
pub struct PlaybackDebugInfo {
    pub demuxers: Vec<DemuxerDebugInfo>,
    // Empty while there is no audio to play.
    pub audio_output: Option<AudioOutputDebugInfo>,
}

#[cfg(test)]
mod tests;

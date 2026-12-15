/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::tests::read_test_file;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::demuxer::{Demuxer, DemuxerTrackReader};
use libmedia_rust::demuxer_registry::create_demuxer;
use libmedia_rust::incrementally_populated_stream::IncrementallyPopulatedStream;
use libmedia_rust::media_stream::MediaStream;
use libmedia_rust::track::Track;
use libmedia_rust::track_type::TrackType;
use std::sync::Arc;

mod av1_decode;
mod h264_decode;
#[cfg(target_os = "linux")]
mod h265_decode;
#[cfg(target_os = "linux")]
mod system_ffmpeg;
#[cfg(feature = "platform-decoders")]
mod vp9_decode;

pub(crate) struct DemuxedTrack {
    // Keeps the demuxer that the reader reads through.
    _demuxer: Arc<dyn Demuxer>,
    pub track: Track,
    pub reader: Box<dyn DemuxerTrackReader>,
}

impl DemuxedTrack {
    pub fn next_sample(&mut self) -> CodedFrame {
        self.reader.get_next_sample_for_track().unwrap()
    }
}

pub(crate) fn demux_preferred_track(path: &str, track_type: TrackType) -> DemuxedTrack {
    let stream: Arc<dyn MediaStream> = IncrementallyPopulatedStream::create_from_data(&read_test_file(path));
    let demuxer = create_demuxer(&stream).unwrap();
    let track = demuxer.get_preferred_track_for_type(track_type).unwrap();
    assert!(track.is_some());
    let track = track.unwrap();
    let reader = demuxer.create_context_for_track(&track).unwrap();
    DemuxedTrack {
        _demuxer: demuxer,
        track,
        reader,
    }
}

// Rewrites a stream as one without a configuration record: its frames in the format of Annex B, with three-byte start
// codes, and its keyframes led by the record's parameter sets, with four-byte start codes.
#[cfg(all(feature = "platform-decoders", any(target_os = "macos", windows)))]
pub(crate) fn annex_b_frames_of(demuxed: &mut DemuxedTrack) -> Vec<CodedFrame> {
    use libmedia_rust::codec_id::CodecID;
    use libmedia_rust::codecs::nal_unit::NALUnitIterator;
    use libmedia_rust::codecs::{h264, h265};

    let mut frames = Vec::new();
    let mut parameter_sets: Vec<Vec<u8>> = Vec::new();
    let mut nal_unit_length_size = 4;
    while let Ok(sample) = demuxed.reader.get_next_sample_for_track() {
        if let Some(configuration) = sample.new_codec_configuration() {
            if sample.codec_id() == CodecID::H264 {
                let sets = h264::parse_parameter_sets_from_configuration_record(configuration).unwrap();
                parameter_sets = [sets.sequence, sets.picture]
                    .concat()
                    .iter()
                    .map(|set| set.to_vec())
                    .collect();
                nal_unit_length_size = sets.nal_unit_length_size;
            } else {
                let sets = h265::parse_parameter_sets_from_configuration_record(configuration).unwrap();
                parameter_sets = [sets.video, sets.sequence, sets.picture]
                    .concat()
                    .iter()
                    .map(|set| set.to_vec())
                    .collect();
                nal_unit_length_size = sets.nal_unit_length_size;
            }
        }
        let mut data = Vec::new();
        if sample.is_keyframe() {
            for parameter_set in &parameter_sets {
                data.extend_from_slice(&[0, 0, 0, 1]);
                data.extend_from_slice(parameter_set);
            }
        }
        for nal_unit in NALUnitIterator::new(sample.data(), nal_unit_length_size) {
            data.extend_from_slice(&[0, 0, 1]);
            data.extend_from_slice(nal_unit);
        }
        let mut configuration = None;
        if frames.is_empty() {
            configuration = Some(Box::default());
        }
        frames.push(CodedFrame::new(
            sample.codec_id(),
            sample.presentation_timestamp(),
            sample.decode_timestamp(),
            sample.duration(),
            sample.flags(),
            data.into_boxed_slice(),
            configuration,
        ));
    }
    frames
}

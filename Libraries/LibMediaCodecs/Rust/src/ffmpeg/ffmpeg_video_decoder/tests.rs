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

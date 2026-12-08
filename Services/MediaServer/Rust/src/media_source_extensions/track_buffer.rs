/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::media_source_extensions::source_buffer_demuxer::SourceBufferDemuxer;
use ak::time::Duration;
use libmedia_rust::track::Track;
use std::sync::Arc;

// https://w3c.github.io/media-source/#track-buffers
// TrackBuffer holds MSE spec state for a single track. Frame storage is managed by
// the SourceBuffer's SourceBufferDemuxer, which is shared with the PlaybackManager.
pub struct TrackBuffer {
    demuxer: Arc<SourceBufferDemuxer>,
    track: Track,

    // https://w3c.github.io/media-source/#last-decode-timestamp
    last_decode_timestamp: Option<Duration>,

    // https://w3c.github.io/media-source/#last-frame-duration
    last_frame_duration: Option<Duration>,

    // https://w3c.github.io/media-source/#highest-end-timestamp
    highest_end_timestamp: Option<Duration>,

    // https://w3c.github.io/media-source/#need-RAP-flag
    need_random_access_point_flag: bool,
}

impl TrackBuffer {
    pub fn new(demuxer: Arc<SourceBufferDemuxer>, track: &Track) -> Self {
        Self {
            demuxer,
            track: track.clone(),
            last_decode_timestamp: None,
            last_frame_duration: None,
            highest_end_timestamp: None,
            need_random_access_point_flag: true,
        }
    }

    pub fn demuxer(&self) -> &Arc<SourceBufferDemuxer> {
        &self.demuxer
    }

    pub fn track(&self) -> &Track {
        &self.track
    }

    // https://w3c.github.io/media-source/#last-decode-timestamp
    pub fn last_decode_timestamp(&self) -> Option<Duration> {
        self.last_decode_timestamp
    }
    pub fn set_last_decode_timestamp(&mut self, timestamp: Duration) {
        self.last_decode_timestamp = Some(timestamp);
    }
    pub fn unset_last_decode_timestamp(&mut self) {
        self.last_decode_timestamp = None;
    }

    // https://w3c.github.io/media-source/#last-frame-duration
    pub fn last_frame_duration(&self) -> Option<Duration> {
        self.last_frame_duration
    }
    pub fn set_last_frame_duration(&mut self, duration: Duration) {
        self.last_frame_duration = Some(duration);
    }
    pub fn unset_last_frame_duration(&mut self) {
        self.last_frame_duration = None;
    }

    // https://w3c.github.io/media-source/#highest-end-timestamp
    pub fn highest_end_timestamp(&self) -> Option<Duration> {
        self.highest_end_timestamp
    }
    pub fn set_highest_end_timestamp(&mut self, timestamp: Duration) {
        self.highest_end_timestamp = Some(timestamp);
    }
    pub fn unset_highest_end_timestamp(&mut self) {
        self.highest_end_timestamp = None;
    }

    // https://w3c.github.io/media-source/#need-RAP-flag
    pub fn need_random_access_point_flag(&self) -> bool {
        self.need_random_access_point_flag
    }
    pub fn set_need_random_access_point_flag(&mut self, flag: bool) {
        self.need_random_access_point_flag = flag;
    }

    // https://w3c.github.io/media-source/#track-buffer-ranges
    // FIXME: Return a TimeRanges-like structure
    pub fn track_buffer_ranges(&self) {
        // FIXME: Return the presentation time ranges occupied by the coded frames currently stored in the track buffer.
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::demuxer_scan_state::BufferedRangesPolicy;
use crate::time_ranges::TrackBufferedRanges;
use ak::time::Duration;
use libipc_rust::wire::{Decode, Encode};

// https://w3c.github.io/media-source/#dom-appendmode
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum AppendMode {
    Segments,
    Sequence,
}

// https://w3c.github.io/media-source/#dfn-append-state
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum AppendState {
    WaitingForSegment,
    ParsingInitSegment,
    ParsingMediaSegment,
}

// The processor state that its owner reads synchronously. Republished after each command, so a
// read never races a command that has not finished.
#[derive(Clone, Debug, Encode, Decode)]
pub struct PublishedState {
    // https://w3c.github.io/media-source/#track-buffer-ranges
    pub track_buffered_ranges: Vec<TrackBufferedRanges>,
    pub buffered_ranges_policy: BufferedRangesPolicy,
    // https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset
    pub timestamp_offset: Duration,
    // https://w3c.github.io/media-source/#dfn-append-state
    pub append_state: AppendState,
    // https://w3c.github.io/media-source/#dom-appendmode
    pub mode: AppendMode,
    // https://w3c.github.io/media-source/#dfn-generate-timestamps-flag
    pub generate_timestamps_flag: bool,
    // https://w3c.github.io/media-source/#dfn-buffer-full-flag
    pub buffer_full: bool,
    pub highest_presentation_timestamp: Duration,
    pub highest_end_time: Duration,
    pub buffered_bytes: u64,
    pub capacity_bytes: u64,
    pub evictable_bytes: u64,
    pub evictable_bytes_position: Duration,
}

impl Default for PublishedState {
    fn default() -> Self {
        Self {
            track_buffered_ranges: Vec::new(),
            buffered_ranges_policy: BufferedRangesPolicy::AllTracks,
            timestamp_offset: Duration::zero(),
            append_state: AppendState::WaitingForSegment,
            mode: AppendMode::Segments,
            generate_timestamps_flag: false,
            buffer_full: false,
            highest_presentation_timestamp: Duration::zero(),
            highest_end_time: Duration::zero(),
            buffered_bytes: 0,
            capacity_bytes: 0,
            evictable_bytes: 0,
            evictable_bytes_position: Duration::zero(),
        }
    }
}

#[cfg(test)]
mod tests;

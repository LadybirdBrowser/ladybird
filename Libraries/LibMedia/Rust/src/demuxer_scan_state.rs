/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::time_ranges::{BufferedRanges, BufferedRangesScan, Range, TimeRanges, TrackBufferedRanges};
use ak::time::Duration;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::cmp::max;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BufferedRangesPolicy {
    EnabledTracks,
    AllTracks,
}

#[derive(Clone, Debug, Default)]
pub struct CombinedScanState {
    pub time_ranges: TimeRanges,
    pub reached_end_of_stream: bool,
    pub resource_is_complete: bool,
    pub duration: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
pub struct DemuxerScanState {
    // Includes every audio and video track, even those with no buffered ranges.
    pub track_buffered_ranges: Vec<TrackBufferedRanges>,
    // Chosen by the demuxer, to allow the intersection over active source buffers for MSE.
    pub buffered_ranges_policy: BufferedRangesPolicy,
    pub reached_end_of_stream: bool,
    pub resource_is_complete: bool,
    pub duration: Duration,
}

impl Default for DemuxerScanState {
    fn default() -> Self {
        Self {
            track_buffered_ranges: Vec::new(),
            buffered_ranges_policy: BufferedRangesPolicy::EnabledTracks,
            reached_end_of_stream: false,
            resource_is_complete: false,
            duration: Duration::zero(),
        }
    }
}

impl DemuxerScanState {
    pub fn create_from_track_scans(
        track_scans: Vec<BufferedRangesScan>,
        minimum_duration: Duration,
        closing_bytes_are_available: bool,
    ) -> DemuxerScanState {
        let mut state = DemuxerScanState {
            duration: minimum_duration,
            reached_end_of_stream: closing_bytes_are_available && !track_scans.is_empty(),
            ..DemuxerScanState::default()
        };
        for scan in track_scans {
            state.duration = max(state.duration, scan.time_ranges.highest_end_time());
            if !scan.last_byte_range_has_samples {
                state.reached_end_of_stream = false;
            }
            state.track_buffered_ranges.push(TrackBufferedRanges {
                track_identifier: scan.track_identifier,
                time_ranges: scan.time_ranges,
                reached_end_of_stream: closing_bytes_are_available && scan.last_byte_range_has_samples,
            });
        }
        state
    }

    pub fn buffered_ranges(&self) -> TimeRanges {
        self.combined_scan_state(&|_| true).time_ranges
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-buffered
    pub fn combined_scan_state(&self, is_track_enabled: &dyn Fn(u64) -> bool) -> CombinedScanState {
        // NB: Files restrict this calculation to enabled tracks; SourceBuffers include all tracks.
        let includes_track = |identifier: u64| {
            self.buffered_ranges_policy == BufferedRangesPolicy::AllTracks || is_track_enabled(identifier)
        };
        let mut result = CombinedScanState {
            duration: self.duration,
            resource_is_complete: self.resource_is_complete,
            ..CombinedScanState::default()
        };
        let mut highest_end_time = Duration::zero();
        let mut has_tracks = false;
        let mut all_tracks_ended = true;
        for ranges in &self.track_buffered_ranges {
            if !includes_track(ranges.track_identifier) {
                continue;
            }
            has_tracks = true;
            all_tracks_ended &= ranges.reached_end_of_stream;
            highest_end_time = max(highest_end_time, ranges.time_ranges.highest_end_time());
        }
        result.reached_end_of_stream = if self.buffered_ranges_policy == BufferedRangesPolicy::AllTracks {
            self.reached_end_of_stream
        } else {
            has_tracks && all_tracks_ended
        };

        let mut intersection = TimeRanges::from_ranges(&[Range {
            start: Duration::zero(),
            end: highest_end_time,
        }]);
        for ranges in &self.track_buffered_ranges {
            if !includes_track(ranges.track_identifier) {
                continue;
            }
            let mut track_ranges = ranges.time_ranges.clone();

            // NB: AllTracks follows SourceBuffer's buffered attribute. File tracks can reach their ends independently.
            let track_has_ended = if self.buffered_ranges_policy == BufferedRangesPolicy::AllTracks {
                self.reached_end_of_stream
            } else {
                ranges.reached_end_of_stream
            };
            if track_has_ended && !track_ranges.is_empty() {
                let last_start = track_ranges[track_ranges.size().wrapping_sub(1)].start;
                track_ranges.add_range(last_start, highest_end_time, Duration::zero());
            }
            intersection = intersection.intersection(&track_ranges);
        }
        result.time_ranges = intersection;
        result
    }

    // The sources' combined ranges follow the steps of HTMLMediaElement's buffered attribute as extended by MSE.
    // https://w3c.github.io/media-source/#htmlmediaelement-extensions-buffered
    pub fn buffered_ranges_of_sources(sources: &[CombinedScanState]) -> BufferedRanges {
        if sources.is_empty() {
            return BufferedRanges::default();
        }

        // A file's declared duration may lie beyond its tracks' data, and counts as buffered once its data has ended.
        let mut highest_end_time = Duration::zero();
        for source in sources {
            highest_end_time = max(highest_end_time, source.duration);
        }

        let mut intersection = TimeRanges::from_ranges(&[Range {
            start: Duration::zero(),
            end: highest_end_time,
        }]);
        let mut resource_is_complete = true;
        for source in sources {
            resource_is_complete &= source.resource_is_complete;
            let mut source_ranges = source.time_ranges.clone();
            if source.reached_end_of_stream && !source_ranges.is_empty() {
                let last_start = source_ranges[source_ranges.size().wrapping_sub(1)].start;
                source_ranges.add_range(last_start, highest_end_time, Duration::zero());
            }
            intersection = intersection.intersection(&source_ranges);
        }
        BufferedRanges {
            time_ranges: intersection,
            resource_is_complete,
        }
    }
}

impl Encode for BufferedRangesPolicy {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&(*self as u8))
    }
}

impl Decode for BufferedRangesPolicy {
    const MIN_ENCODED_SIZE: usize = size_of::<u8>();

    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        match decoder.decode::<u8>()? {
            0 => Ok(Self::EnabledTracks),
            1 => Ok(Self::AllTracks),
            _ => Err(DecodeError::InvalidValue("IPC: Invalid buffered ranges policy")),
        }
    }
}

#[cfg(test)]
mod tests;

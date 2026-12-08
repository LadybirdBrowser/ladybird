/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2022-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::demuxer_scan_state::{CombinedScanState, DemuxerScanState};
use crate::media_timeline::MediaTimeline;
use crate::time_ranges::{BufferedRanges, Range, TimeRanges};
use ak::time::Duration;
use std::cmp::{max, min};

// Shared with the proxies of a playback manager in another process, so that both report the same ranges.
// https://w3c.github.io/media-source/#htmlmediaelement-extensions-seekable
// NB: The spec defines these ranges for a media element with a MediaSource attached; they apply to every source alike.
pub fn seekable_time_range(buffered: &TimeRanges, timeline: &MediaTimeline) -> Option<Range> {
    // AD-HOC: The ranges start at the earliest possible position instead of 0. A MediaSource's is always 0, its
    //         presentation start time.
    let start = timeline.earliest_possible_position;

    // -> If recent duration equals positive Infinity:
    if timeline.duration == Duration::max() {
        // 1. If recent live seekable range is not empty:
        if let Some(live_seekable_range) = timeline.live_seekable_range {
            // 1. Let union ranges be the union of recent live seekable range and the HTMLMediaElement's buffered
            //    attribute.
            // 2. Return a single range with a start time equal to the earliest start time in union ranges and an end
            //    time equal to the highest end time in union ranges and abort these steps.
            let mut union_start = live_seekable_range.start;
            let mut union_end = live_seekable_range.end;
            if !buffered.is_empty() {
                union_start = min(union_start, buffered[0].start);
                union_end = max(union_end, buffered.highest_end_time());
            }
            return Some(Range {
                start: union_start,
                end: union_end,
            });
        }

        // 2. If the HTMLMediaElement's buffered attribute returns an empty TimeRanges object, then return an empty
        //    TimeRanges object and abort these steps.
        if buffered.is_empty() {
            return None;
        }

        // 3. Return a single range with a start time of 0 and an end time equal to the highest end time reported by the
        //    HTMLMediaElement's buffered attribute.
        return Some(Range {
            start,
            end: buffered.highest_end_time(),
        });
    }

    // -> Otherwise:
    //    Return a single range with a start time of 0 and an end time equal to recent duration.
    Some(Range {
        start,
        end: timeline.duration,
    })
}

pub fn buffered_time_ranges_of_sources(
    enabled_sources: &[CombinedScanState],
    timeline: &MediaTimeline,
) -> BufferedRanges {
    let mut buffered = DemuxerScanState::buffered_ranges_of_sources(enabled_sources);
    // Demuxers may report data from the start of the resource as buffered from zero, before the earliest possible
    // position.
    let seekable = seekable_time_range(&buffered.time_ranges, timeline);
    if let Some(seekable) = seekable {
        buffered.time_ranges = buffered.time_ranges.intersection(&TimeRanges::from_ranges(&[seekable]));
    }
    buffered
}

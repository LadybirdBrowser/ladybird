/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::demuxer_scan_state::{BufferedRangesPolicy, CombinedScanState, DemuxerScanState};
use crate::media_timeline::MediaTimeline;
use crate::playback_manager;

fn ms(milliseconds: i64) -> Duration {
    Duration::from_milliseconds(milliseconds)
}

fn time_ranges(ranges: &[(Duration, Duration)]) -> TimeRanges {
    let ranges: Vec<Range> = ranges.iter().map(|&(start, end)| Range { start, end }).collect();
    TimeRanges::from_ranges(&ranges)
}

fn range(start: Duration, end: Duration) -> Range {
    Range { start, end }
}

// Frames at 60 fps whose timestamps are rounded to whole milliseconds while their duration isn't, as in a WebM stream,
// so that most of them don't quite reach the next frame.
fn rounded_frame_start(index: i64) -> Duration {
    ms(index.wrapping_mul(1000).wrapping_add(30) / 60)
}

const ROUNDED_FRAME_DURATION: Duration = Duration::from_nanoseconds(16_666_667);

#[test]
fn buffered_sources_without_sources_are_not_complete() {
    let report = DemuxerScanState::buffered_ranges_of_sources(&[]);
    assert!(report.time_ranges.is_empty());
    assert!(!report.resource_is_complete);
}

#[test]
fn buffered_sources_intersect_ranges_and_completeness() {
    let mut sources: [CombinedScanState; 2] = Default::default();
    sources[0].time_ranges = time_ranges(&[(ms(0), ms(800))]);
    sources[0].duration = ms(1000);
    sources[0].resource_is_complete = true;
    sources[1].time_ranges = time_ranges(&[(ms(200), ms(1000))]);
    sources[1].duration = ms(1000);

    let mut report = DemuxerScanState::buffered_ranges_of_sources(&sources);
    assert_eq!(report.time_ranges, time_ranges(&[(ms(200), ms(800))]));
    assert!(!report.resource_is_complete);

    sources[1].resource_is_complete = true;
    report = DemuxerScanState::buffered_ranges_of_sources(&sources);
    assert_eq!(report.time_ranges, time_ranges(&[(ms(200), ms(800))]));
    assert!(report.resource_is_complete);

    // Completeness is not inferred from EOF or time coverage, and must include every source.
    sources[0].resource_is_complete = false;
    sources[0].reached_end_of_stream = true;
    report = DemuxerScanState::buffered_ranges_of_sources(&sources);
    assert_eq!(report.time_ranges, time_ranges(&[(ms(200), ms(1000))]));
    assert!(!report.resource_is_complete);
}

#[test]
fn buffered_sources_with_disjoint_ranges_can_still_be_complete() {
    let mut sources: [CombinedScanState; 2] = Default::default();
    sources[0].time_ranges = time_ranges(&[(ms(0), ms(100))]);
    sources[1].time_ranges = time_ranges(&[(ms(200), ms(300))]);
    for source in &mut sources {
        source.duration = ms(300);
        source.resource_is_complete = true;
    }
    let report = DemuxerScanState::buffered_ranges_of_sources(&sources);
    assert!(report.time_ranges.is_empty());
    assert!(report.resource_is_complete);
}

fn track(track_identifier: u64, time_ranges: TimeRanges, reached_end_of_stream: bool) -> TrackBufferedRanges {
    TrackBufferedRanges {
        track_identifier,
        time_ranges,
        reached_end_of_stream,
    }
}

#[test]
fn file_buffering_uses_enabled_track_identifiers() {
    let mut state = DemuxerScanState {
        duration: ms(1000),
        ..DemuxerScanState::default()
    };
    state.track_buffered_ranges = vec![
        track(41, time_ranges(&[(ms(100), ms(1000))]), false),
        track(7, time_ranges(&[(ms(200), ms(1000))]), false),
        track(99, time_ranges(&[(ms(0), ms(1000))]), false),
    ];
    assert_eq!(
        state.combined_scan_state(&|id| id == 99 || id == 41).time_ranges,
        time_ranges(&[(ms(100), ms(1000))])
    );
    assert_eq!(
        state.combined_scan_state(&|id| id == 7 || id == 99).time_ranges,
        time_ranges(&[(ms(200), ms(1000))])
    );
    assert_eq!(state.track_buffered_ranges.len(), 3);
}

#[test]
fn file_buffering_includes_empty_tracks() {
    let scans = vec![
        BufferedRangesScan {
            time_ranges: time_ranges(&[(ms(0), ms(1000))]),
            last_byte_range_has_samples: true,
            track_identifier: 4,
        },
        BufferedRangesScan {
            time_ranges: TimeRanges::new(),
            last_byte_range_has_samples: false,
            track_identifier: 8,
        },
    ];
    let mut state = DemuxerScanState::create_from_track_scans(scans, ms(1000), true);
    assert_eq!(state.track_buffered_ranges.len(), 2);
    state.resource_is_complete = true;
    let filtered = state.combined_scan_state(&|_| true);
    assert!(filtered.time_ranges.is_empty());
    assert!(!filtered.reached_end_of_stream);
    assert!(filtered.resource_is_complete);
    let none = state.combined_scan_state(&|_| false);
    assert!(none.time_ranges.is_empty());
    assert!(!none.reached_end_of_stream);
    assert!(none.resource_is_complete);
    assert_eq!(
        state.combined_scan_state(&|id| id == 4).time_ranges,
        time_ranges(&[(ms(0), ms(1000))])
    );
}

#[test]
fn inactive_file_tracks_do_not_limit_the_playback_endpoint() {
    let mut state = DemuxerScanState {
        duration: ms(1000),
        resource_is_complete: false,
        ..DemuxerScanState::default()
    };
    state.track_buffered_ranges = vec![
        track(1, time_ranges(&[(ms(0), ms(900))]), true),
        track(2, time_ranges(&[(ms(200), ms(500))]), false),
    ];
    let filtered = state.combined_scan_state(&|id| id == 1);
    assert!(filtered.reached_end_of_stream);
    assert!(!filtered.resource_is_complete);
    let sources = [filtered];
    assert_eq!(
        DemuxerScanState::buffered_ranges_of_sources(&sources).time_ranges,
        time_ranges(&[(ms(0), ms(1000))])
    );
}

#[test]
fn file_tracks_extend_independently_but_mse_tracks_do_not() {
    let mut state = DemuxerScanState {
        track_buffered_ranges: vec![
            track(1, time_ranges(&[(ms(0), ms(500))]), true),
            track(2, time_ranges(&[(ms(100), ms(900))]), false),
        ],
        ..DemuxerScanState::default()
    };
    assert_eq!(
        state.combined_scan_state(&|_| true).time_ranges,
        time_ranges(&[(ms(100), ms(900))])
    );

    state.buffered_ranges_policy = BufferedRangesPolicy::AllTracks;
    let reject_all = |_: u64| -> bool { unreachable!() };
    let mut mse = state.combined_scan_state(&reject_all);
    assert!(!mse.reached_end_of_stream);
    assert_eq!(mse.time_ranges, time_ranges(&[(ms(100), ms(500))]));
    state.reached_end_of_stream = true;
    mse = state.combined_scan_state(&reject_all);
    assert!(mse.reached_end_of_stream);
    assert_eq!(mse.time_ranges, time_ranges(&[(ms(100), ms(900))]));
}

// add_range()

#[test]
fn add_range_to_empty() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(200), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(100), ms(200))]));
}

#[test]
fn add_range_invalid_is_no_op() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(200), ms(100), Duration::zero());
    assert!(ranges.is_empty());
    ranges.add_range(ms(100), ms(100), Duration::zero());
    assert!(ranges.is_empty());
}

#[test]
fn add_range_before_existing() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(500), ms(1000), Duration::zero());
    ranges.add_range(ms(100), ms(300), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(100), ms(300)), (ms(500), ms(1000))]));
}

#[test]
fn add_range_after_existing() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(300), Duration::zero());
    ranges.add_range(ms(500), ms(1000), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(100), ms(300)), (ms(500), ms(1000))]));
}

#[test]
fn add_range_adjacent_extends_end() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(500), ms(600), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(600))]));
}

#[test]
fn add_range_adjacent_extends_start() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(500), ms(1000), Duration::zero());
    ranges.add_range(ms(300), ms(500), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(300), ms(1000))]));
}

#[test]
fn add_range_overlapping_extends_end() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(300), ms(700), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(700))]));
}

#[test]
fn add_range_overlapping_extends_start() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(500), ms(1000), Duration::zero());
    ranges.add_range(ms(300), ms(700), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(300), ms(1000))]));
}

#[test]
fn add_range_inside_existing_is_no_op() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(1000), Duration::zero());
    ranges.add_range(ms(300), ms(700), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(1000))]));
}

#[test]
fn add_range_enclosing_existing() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(300), ms(700), Duration::zero());
    ranges.add_range(ms(0), ms(1000), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(1000))]));
}

#[test]
fn add_range_bridges_two_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(700), ms(1000), Duration::zero());
    ranges.add_range(ms(400), ms(800), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(1000))]));
}

#[test]
fn add_range_bridges_three_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(200), Duration::zero());
    ranges.add_range(ms(400), ms(600), Duration::zero());
    ranges.add_range(ms(800), ms(1000), Duration::zero());
    ranges.add_range(ms(100), ms(900), Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(1000))]));
}

#[test]
fn add_range_between_existing_no_overlap() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(200), Duration::zero());
    ranges.add_range(ms(800), ms(1000), Duration::zero());
    ranges.add_range(ms(400), ms(600), Duration::zero());
    assert_eq!(
        ranges,
        time_ranges(&[(ms(0), ms(200)), (ms(400), ms(600)), (ms(800), ms(1000))])
    );
}

#[test]
fn add_range_sequential_frames() {
    let mut ranges = TimeRanges::new();
    for i in 0..100i64 {
        ranges.add_range(
            ms(i.wrapping_mul(33)),
            ms(i.wrapping_add(1).wrapping_mul(33)),
            Duration::zero(),
        );
    }
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(3300))]));
}

// remove_range()

#[test]
fn remove_range_from_empty() {
    let mut ranges = TimeRanges::new();
    ranges.remove_range(ms(0), ms(100));
    assert!(ranges.is_empty());
}

#[test]
fn remove_range_no_overlap() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.remove_range(ms(600), ms(700));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(500))]));
}

#[test]
fn remove_range_entire_range() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.remove_range(ms(0), ms(500));
    assert!(ranges.is_empty());
}

#[test]
fn remove_range_splits_range() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(1000), Duration::zero());
    ranges.remove_range(ms(300), ms(700));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(300)), (ms(700), ms(1000))]));
}

#[test]
fn remove_range_trims_start() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(1000), Duration::zero());
    ranges.remove_range(ms(0), ms(500));
    assert_eq!(ranges, time_ranges(&[(ms(500), ms(1000))]));
}

#[test]
fn remove_range_trims_end() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(1000), Duration::zero());
    ranges.remove_range(ms(500), ms(1000));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(500))]));
}

#[test]
fn remove_range_across_multiple_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(200), Duration::zero());
    ranges.add_range(ms(400), ms(600), Duration::zero());
    ranges.add_range(ms(800), ms(1000), Duration::zero());
    ranges.remove_range(ms(100), ms(900));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(100)), (ms(900), ms(1000))]));
}

// add_range() with a maximum gap

#[test]
fn add_range_bridges_gaps_up_to_the_maximum() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_range(ms(300), ms(400), Duration::zero());
    ranges.add_range(ms(150), ms(250), ms(50));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(400))]));
}

#[test]
fn add_range_keeps_gaps_over_the_maximum() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_range(ms(160), ms(200), ms(50));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(100)), (ms(160), ms(200))]));
}

#[test]
fn adding_with_a_maximum_gap_matches_coalescing_afterwards() {
    let maximum_gap = ROUNDED_FRAME_DURATION + ROUNDED_FRAME_DURATION;
    let mut exact = TimeRanges::new();
    let mut bridged = TimeRanges::new();
    for index in 0..6000i64 {
        // A real gap, which nothing bridges.
        if (3000..3010).contains(&index) {
            continue;
        }
        let start = rounded_frame_start(index);
        exact.add_range(start, start + ROUNDED_FRAME_DURATION, Duration::zero());
        bridged.add_range(start, start + ROUNDED_FRAME_DURATION, maximum_gap);
    }
    assert!(exact.size() > 3000);
    assert_eq!(bridged.size(), 2);
    assert_eq!(bridged, exact.coalesced(maximum_gap));
}

// add_ranges()

#[test]
fn add_ranges_to_empty_in_descending_order() {
    let mut ranges = TimeRanges::new();
    ranges.add_ranges(
        &[
            range(ms(500), ms(600)),
            range(ms(300), ms(400)),
            range(ms(100), ms(200)),
        ],
        Duration::zero(),
    );
    assert_eq!(
        ranges,
        time_ranges(&[(ms(100), ms(200)), (ms(300), ms(400)), (ms(500), ms(600))])
    );
}

#[test]
fn add_ranges_merges_with_existing_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_range(ms(400), ms(500), Duration::zero());
    ranges.add_ranges(
        &[
            range(ms(450), ms(700)),
            range(ms(100), ms(200)),
            range(ms(800), ms(900)),
            range(ms(150), ms(250)),
        ],
        Duration::zero(),
    );
    assert_eq!(
        ranges,
        time_ranges(&[(ms(0), ms(250)), (ms(400), ms(700)), (ms(800), ms(900))])
    );
}

#[test]
fn add_ranges_bridges_existing_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_range(ms(200), ms(300), Duration::zero());
    ranges.add_ranges(&[range(ms(150), ms(250)), range(ms(50), ms(150))], Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(300))]));
}

#[test]
fn add_ranges_ignores_invalid_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(200), Duration::zero());
    ranges.add_ranges(&[range(ms(300), ms(300)), range(ms(500), ms(400))], Duration::zero());
    assert_eq!(ranges, time_ranges(&[(ms(100), ms(200))]));
}

#[test]
fn add_ranges_bridges_gaps_up_to_the_maximum() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_range(ms(300), ms(400), Duration::zero());
    ranges.add_ranges(&[range(ms(150), ms(250))], ms(50));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(400))]));
}

#[test]
fn add_ranges_keeps_gaps_over_the_maximum() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(100), Duration::zero());
    ranges.add_ranges(&[range(ms(160), ms(200))], ms(50));
    assert_eq!(ranges, time_ranges(&[(ms(0), ms(100)), (ms(160), ms(200))]));
}

#[test]
fn adding_ranges_with_a_maximum_gap_matches_coalescing_afterwards() {
    let maximum_gap = ROUNDED_FRAME_DURATION + ROUNDED_FRAME_DURATION;
    let mut exact = TimeRanges::new();
    let mut frame_intervals: Vec<Range> = Vec::new();
    for index in (0..6000i64).rev() {
        // A real gap, which nothing bridges.
        if (3000..3010).contains(&index) {
            continue;
        }
        let start = rounded_frame_start(index);
        exact.add_range(start, start + ROUNDED_FRAME_DURATION, Duration::zero());
        frame_intervals.push(range(start, start + ROUNDED_FRAME_DURATION));
    }
    let mut bridged = TimeRanges::new();
    bridged.add_ranges(&frame_intervals, maximum_gap);
    assert!(exact.size() > 3000);
    assert_eq!(bridged.size(), 2);
    assert_eq!(bridged, exact.coalesced(maximum_gap));
}

// highest_end_time()

#[test]
fn highest_end_time_empty() {
    let ranges = TimeRanges::new();
    assert_eq!(ranges.highest_end_time(), Duration::zero());
}

#[test]
fn highest_end_time() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(700), ms(1000), Duration::zero());
    assert_eq!(ranges.highest_end_time(), ms(1000));
}

// coalesced()

#[test]
fn coalesced_no_change() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(1000), ms(1500), Duration::zero());
    assert_eq!(
        ranges.coalesced(ms(100)),
        time_ranges(&[(ms(0), ms(500)), (ms(1000), ms(1500))])
    );
}

#[test]
fn coalesced_merges_small_gap() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(550), ms(1000), Duration::zero());
    assert_eq!(ranges.coalesced(ms(100)), time_ranges(&[(ms(0), ms(1000))]));
}

#[test]
fn coalesced_merges_exact_threshold() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(600), ms(1000), Duration::zero());
    assert_eq!(ranges.coalesced(ms(100)), time_ranges(&[(ms(0), ms(1000))]));
}

// intersection()

#[test]
fn intersection_no_overlap() {
    let mut a = TimeRanges::new();
    let mut b = TimeRanges::new();
    a.add_range(ms(0), ms(500), Duration::zero());
    b.add_range(ms(600), ms(1000), Duration::zero());
    assert!(a.intersection(&b).is_empty());
}

#[test]
fn intersection_partial_overlap() {
    let mut a = TimeRanges::new();
    let mut b = TimeRanges::new();
    a.add_range(ms(0), ms(700), Duration::zero());
    b.add_range(ms(300), ms(1000), Duration::zero());
    assert_eq!(a.intersection(&b), time_ranges(&[(ms(300), ms(700))]));
}

#[test]
fn intersection_one_inside_other() {
    let mut a = TimeRanges::new();
    let mut b = TimeRanges::new();
    a.add_range(ms(0), ms(1000), Duration::zero());
    b.add_range(ms(300), ms(700), Duration::zero());
    assert_eq!(a.intersection(&b), time_ranges(&[(ms(300), ms(700))]));
}

#[test]
fn intersection_multiple_ranges() {
    let mut a = TimeRanges::new();
    let mut b = TimeRanges::new();
    a.add_range(ms(0), ms(500), Duration::zero());
    a.add_range(ms(700), ms(1000), Duration::zero());
    b.add_range(ms(300), ms(800), Duration::zero());
    assert_eq!(
        a.intersection(&b),
        time_ranges(&[(ms(300), ms(500)), (ms(700), ms(800))])
    );
}

#[test]
fn intersection_with_empty() {
    let mut a = TimeRanges::new();
    let b = TimeRanges::new();
    a.add_range(ms(0), ms(1000), Duration::zero());
    assert!(a.intersection(&b).is_empty());
}

// range_at_or_after()

#[test]
fn range_at_or_after_empty() {
    let ranges = TimeRanges::new();
    assert!(ranges.range_at_or_after(ms(0)).is_none());
}

#[test]
fn range_at_or_after_inside_range() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(500), Duration::zero());
    assert_eq!(ranges.range_at_or_after(ms(300)), Some(range(ms(100), ms(500))));
}

#[test]
fn range_at_or_after_before_range() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(500), Duration::zero());
    assert_eq!(ranges.range_at_or_after(ms(0)), Some(range(ms(100), ms(500))));
}

#[test]
fn range_at_or_after_after_all_ranges() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(100), ms(500), Duration::zero());
    assert!(ranges.range_at_or_after(ms(600)).is_none());
}

#[test]
fn range_at_or_after_in_gap_returns_next() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(200), Duration::zero());
    ranges.add_range(ms(500), ms(700), Duration::zero());
    assert_eq!(ranges.range_at_or_after(ms(300)), Some(range(ms(500), ms(700))));
}

#[test]
fn range_at_or_after_at_range_boundary() {
    let mut ranges = TimeRanges::new();
    ranges.add_range(ms(0), ms(500), Duration::zero());
    ranges.add_range(ms(700), ms(1000), Duration::zero());
    assert_eq!(ranges.range_at_or_after(ms(0)), Some(range(ms(0), ms(500))));
    assert_eq!(ranges.range_at_or_after(ms(500)), Some(range(ms(0), ms(500))));
    assert_eq!(ranges.range_at_or_after(ms(501)), Some(range(ms(700), ms(1000))));
}

#[test]
fn seekable_range_follows_the_duration_and_the_live_seekable_range() {
    let mut timeline = MediaTimeline {
        duration: ms(12000),
        ..MediaTimeline::default()
    };
    let mut buffered = time_ranges(&[(ms(2000), ms(10000))]);
    assert_eq!(
        playback_manager::seekable_time_range(&buffered, &timeline),
        Some(range(ms(0), ms(12000)))
    );

    // An unbounded duration ends the range where the buffered ranges end.
    timeline.duration = Duration::max();
    assert_eq!(
        playback_manager::seekable_time_range(&buffered, &timeline),
        Some(range(ms(0), ms(10000)))
    );
    assert!(playback_manager::seekable_time_range(&TimeRanges::new(), &timeline).is_none());

    // A live seekable range is joined with the buffered ranges.
    timeline.live_seekable_range = Some(range(ms(5000), ms(20000)));
    buffered = time_ranges(&[(ms(8000), ms(25000))]);
    assert_eq!(
        playback_manager::seekable_time_range(&buffered, &timeline),
        Some(range(ms(5000), ms(25000)))
    );
}

#[test]
fn seekable_range_starts_at_the_earliest_possible_position() {
    let mut timeline = MediaTimeline {
        duration: ms(12000),
        live_seekable_range: None,
        earliest_possible_position: ms(10000),
    };
    let buffered = time_ranges(&[(ms(0), ms(12000))]);
    assert_eq!(
        playback_manager::seekable_time_range(&buffered, &timeline),
        Some(range(ms(10000), ms(12000)))
    );

    timeline.duration = Duration::max();
    assert_eq!(
        playback_manager::seekable_time_range(&buffered, &timeline),
        Some(range(ms(10000), ms(12000)))
    );
}

#[test]
fn buffered_ranges_are_clamped_to_the_seekable_range() {
    let mut sources: [CombinedScanState; 1] = Default::default();
    sources[0].time_ranges = time_ranges(&[(ms(0), ms(10500)), (ms(11000), ms(12000))]);
    sources[0].duration = ms(12000);

    let mut timeline = MediaTimeline {
        duration: ms(12000),
        live_seekable_range: None,
        earliest_possible_position: ms(10000),
    };
    let mut report = playback_manager::buffered_time_ranges_of_sources(&sources, &timeline);
    assert_eq!(
        report.time_ranges,
        time_ranges(&[(ms(10000), ms(10500)), (ms(11000), ms(12000))])
    );

    // A source with its earliest possible position at zero, as a MediaSource's is, reports its ranges as they are.
    timeline.earliest_possible_position = Duration::default();
    report = playback_manager::buffered_time_ranges_of_sources(&sources, &timeline);
    assert_eq!(report.time_ranges, sources[0].time_ranges);
}

#[test]
fn ranges_are_formatted_as_bracketed_lists() {
    assert_eq!(range(ms(1500), ms(2000)).to_string(), "1.5-2");
    assert_eq!(TimeRanges::new().to_string(), "[]");
    assert_eq!(
        time_ranges(&[(ms(0), ms(500)), (ms(700), ms(1000))]).to_string(),
        "[0-0.5, 0.7-1]"
    );
}

fn duration_bytes(seconds: i64, nanoseconds: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&seconds.to_ne_bytes());
    bytes.extend_from_slice(&nanoseconds.to_ne_bytes());
    bytes
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut encoder = Encoder::new();
    encoder.encode(value).unwrap();
    encoder.finish().0
}

fn decode<T: Decode>(bytes: &[u8]) -> Result<T, DecodeError> {
    let mut decoder = Decoder::new(bytes, []);
    let value = decoder.decode()?;
    assert!(decoder.is_at_end());
    Ok(value)
}

#[test]
fn a_range_goes_as_its_start_and_end() {
    let mut expected = duration_bytes(1, 500_000_000);
    expected.extend(duration_bytes(2, 0));
    let value = range(ms(1500), ms(2000));
    assert_eq!(encode(&value), expected);
    assert_eq!(decode::<Range>(&expected), Ok(value));
}

#[test]
fn a_range_ending_before_its_start_is_refused() {
    let mut bytes = duration_bytes(2, 0);
    bytes.extend(duration_bytes(1, 0));
    assert_eq!(
        decode::<Range>(&bytes),
        Err(DecodeError::InvalidValue("IPC: Invalid time range"))
    );

    let mut empty = duration_bytes(1, 0);
    empty.extend(duration_bytes(1, 0));
    assert_eq!(decode::<Range>(&empty), Ok(range(ms(1000), ms(1000))));
}

#[test]
fn time_ranges_go_as_a_64_bit_count_and_their_ranges() {
    let mut expected = Vec::new();
    expected.extend_from_slice(&2u64.to_ne_bytes());
    expected.extend(duration_bytes(0, 0));
    expected.extend(duration_bytes(0, 500_000_000));
    expected.extend(duration_bytes(0, 700_000_000));
    expected.extend(duration_bytes(1, 0));
    let value = time_ranges(&[(ms(0), ms(500)), (ms(700), ms(1000))]);
    assert_eq!(encode(&value), expected);
    assert_eq!(decode::<TimeRanges>(&expected), Ok(value));

    assert_eq!(encode(&TimeRanges::new()), 0u64.to_ne_bytes());
    assert_eq!(decode::<TimeRanges>(&0u64.to_ne_bytes()), Ok(TimeRanges::new()));
}

#[test]
fn decoded_time_ranges_that_are_not_normalized_are_refused() {
    let encoded_ranges = |ranges: &[(i64, i64)]| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&(ranges.len() as u64).to_ne_bytes());
        for &(start_seconds, end_seconds) in ranges {
            bytes.extend(duration_bytes(start_seconds, 0));
            bytes.extend(duration_bytes(end_seconds, 0));
        }
        bytes
    };
    let refusal = Err(DecodeError::InvalidValue("IPC: Time ranges are not normalized"));

    let out_of_order = encoded_ranges(&[(3, 4), (0, 1)]);
    assert_eq!(decode::<TimeRanges>(&out_of_order), refusal);
    let overlapping = encoded_ranges(&[(0, 2), (1, 3)]);
    assert_eq!(decode::<TimeRanges>(&overlapping), refusal);
    let touching = encoded_ranges(&[(0, 1), (1, 2)]);
    assert_eq!(decode::<TimeRanges>(&touching), refusal);
    let empty = encoded_ranges(&[(0, 1), (2, 2)]);
    assert_eq!(decode::<TimeRanges>(&empty), refusal);

    let normalized = encoded_ranges(&[(0, 1), (2, 3)]);
    assert_eq!(
        decode::<TimeRanges>(&normalized),
        Ok(time_ranges(&[(ms(0), ms(1000)), (ms(2000), ms(3000))]))
    );
}

#[test]
fn time_ranges_with_an_invalid_range_or_too_few_ranges_are_refused() {
    let mut invalid = Vec::new();
    invalid.extend_from_slice(&1u64.to_ne_bytes());
    invalid.extend(duration_bytes(2, 0));
    invalid.extend(duration_bytes(1, 0));
    assert_eq!(
        decode::<TimeRanges>(&invalid),
        Err(DecodeError::InvalidValue("IPC: Invalid time range"))
    );

    let mut truncated = Vec::new();
    truncated.extend_from_slice(&2u64.to_ne_bytes());
    truncated.extend(duration_bytes(0, 0));
    truncated.extend(duration_bytes(1, 0));
    assert_eq!(decode::<TimeRanges>(&truncated), Err(DecodeError::UnexpectedEnd));

    let mut huge_count = Vec::new();
    huge_count.extend_from_slice(&u64::MAX.to_ne_bytes());
    assert_eq!(decode::<TimeRanges>(&huge_count), Err(DecodeError::UnexpectedEnd));
}

#[test]
fn track_buffered_ranges_go_as_identifier_ranges_and_end_of_stream() {
    let mut expected = Vec::new();
    expected.extend_from_slice(&41u64.to_ne_bytes());
    expected.extend_from_slice(&1u64.to_ne_bytes());
    expected.extend(duration_bytes(0, 100_000_000));
    expected.extend(duration_bytes(0, 200_000_000));
    expected.push(1);
    let value = track(41, time_ranges(&[(ms(100), ms(200))]), true);
    assert_eq!(encode(&value), expected);
    assert_eq!(decode::<TrackBufferedRanges>(&expected), Ok(value));
}

#[test]
fn track_buffered_ranges_with_an_invalid_boolean_are_refused() {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&41u64.to_ne_bytes());
    bytes.extend_from_slice(&0u64.to_ne_bytes());
    bytes.push(2);
    assert_eq!(
        decode::<TrackBufferedRanges>(&bytes),
        Err(DecodeError::InvalidBoolean(2))
    );
}

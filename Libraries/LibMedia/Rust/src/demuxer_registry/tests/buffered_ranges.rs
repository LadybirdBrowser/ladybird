/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::incrementally_populated_stream::IncrementallyPopulatedStream;
use crate::test_support::read_test_file;
use crate::test_support::streams::create_demuxer;
use crate::test_support::streams::wait_for_buffered_ranges;
use crate::time_ranges::TimeRanges;
use ak::time::Duration;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use std::sync::Arc;

const KIB: usize = 1024;

struct SplitPoint {
    byte: usize,
    range_end_before_byte: Duration,
    range_start_at_byte: Duration,
}

impl SplitPoint {
    const fn new(byte: usize, range_end_before_byte: Duration, range_start_at_byte: Duration) -> Self {
        Self {
            byte,
            range_end_before_byte,
            range_start_at_byte,
        }
    }

    fn from_time_units(byte: usize, timestamp_prior: i64, timestamp_delta: i64, timebase: u32) -> Self {
        Self::new(
            byte,
            Duration::from_time_units(timestamp_prior, 1, timebase),
            Duration::from_time_units(timestamp_prior + timestamp_delta, 1, timebase),
        )
    }
}

struct Fixture {
    path: &'static str,
    first_split: SplitPoint,
    second_split: SplitPoint,
}

fn read_fixture(path: &str) -> Vec<u8> {
    read_test_file(path)
}

fn create_complete_stream(data: &[u8]) -> Arc<IncrementallyPopulatedStream> {
    IncrementallyPopulatedStream::create_from_data(data)
}

fn create_disjoint_stream(
    data: &[u8],
    first_split: &SplitPoint,
    second_split: &SplitPoint,
) -> Arc<IncrementallyPopulatedStream> {
    assert!(first_split.byte < second_split.byte);
    assert!(second_split.byte < data.len());

    let stream = IncrementallyPopulatedStream::create_empty();
    stream.add_chunk_at(0, &data[..first_split.byte]);
    stream.add_chunk_at(second_split.byte as u64, &data[second_split.byte..]);
    stream.close();
    stream
}

fn expect_valid_ranges(ranges: &TimeRanges) {
    assert!(!ranges.is_empty());

    let mut previous_end = Duration::min();
    for range in ranges {
        assert!(range.start >= Duration::zero());
        assert!(range.end > range.start);
        assert!(range.start >= previous_end);
        previous_end = range.end;
    }
}

fn webm_vorbis_duration(packet_count: i64) -> Duration {
    Duration::from_nanoseconds(packet_count * Duration::from_time_units(1024, 1, 44100).to_nanoseconds())
}

fn expect_complete_file_is_fully_buffered(fixture: &Fixture) {
    eprintln!("-- '{}' fully buffered --", fixture.path);

    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture(fixture.path);
    let demuxer = create_demuxer(&create_complete_stream(&data));
    let duration = demuxer.total_duration().unwrap();
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());

    expect_valid_ranges(&ranges);
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, Duration::zero());
    if fixture.path == "buffered-ranges/tone_vorbis.webm" {
        // The container duration is rounded to milliseconds.
        assert_eq!(ranges[0].end, webm_vorbis_duration(5169));
    } else {
        assert!(ranges[0].end >= duration - Duration::from_microseconds(5));
    }
}

fn expect_disjoint_byte_ranges_produce_disjoint_time_ranges(fixture: &Fixture) {
    eprintln!("-- '{}' disjointed --", fixture.path);

    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture(fixture.path);
    let demuxer = create_demuxer(&create_disjoint_stream(
        &data,
        &fixture.first_split,
        &fixture.second_split,
    ));
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 2);

    expect_valid_ranges(&ranges);
    assert_eq!(ranges.size(), 2);
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end, fixture.first_split.range_end_before_byte);
    assert_eq!(ranges[1].start, fixture.second_split.range_start_at_byte);
    assert!(ranges[0].end < ranges[ranges.size() - 1].start);
}

fn expect_removing_inside_of_complete_file_produces_disjoint_time_ranges(fixture: &Fixture) {
    eprintln!("-- '{}' removed inside --", fixture.path);

    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture(fixture.path);
    let stream = create_complete_stream(&data);
    let demuxer = create_demuxer(&stream);
    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    stream.remove_byte_range(fixture.first_split.byte as u64, fixture.second_split.byte as u64);
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 2);

    expect_valid_ranges(&ranges);
    assert_eq!(ranges.size(), 2);
    assert_eq!(ranges[0].start, Duration::zero());
    assert_eq!(ranges[0].end, fixture.first_split.range_end_before_byte);
    assert_eq!(ranges[1].start, fixture.second_split.range_start_at_byte);
    assert!(ranges[0].end < ranges[ranges.size() - 1].start);
}

fn expect_removing_ends_of_complete_file_produces_middle_time_range(fixture: &Fixture) {
    eprintln!("-- '{}' removed ends --", fixture.path);

    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture(fixture.path);
    let stream = create_complete_stream(&data);
    let demuxer = create_demuxer(&stream);
    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
    stream.remove_byte_range(fixture.second_split.byte as u64, data.len() as u64);
    stream.remove_byte_range(0, fixture.first_split.byte as u64);
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| {
        ranges.size() == 1 && ranges[0].start != Duration::zero()
    });

    expect_valid_ranges(&ranges);
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, fixture.first_split.range_start_at_byte);
    assert_eq!(ranges[0].end, fixture.second_split.range_end_before_byte);
}

fn fixtures() -> [Fixture; 8] {
    const MP3_DELAY: i64 = 576 + 529;
    [
        Fixture {
            path: "buffered-ranges/tone.wav",
            first_split: SplitPoint::from_time_units(256 * KIB, (256 * KIB) as i64 - 78, 0, 192000),
            second_split: SplitPoint::from_time_units(1024 * KIB, (1024 * KIB) as i64 - 78, 0, 192000),
        },
        Fixture {
            path: "buffered-ranges/tone.mp3",
            first_split: SplitPoint::from_time_units(32 * KIB, 84 * 1152 - MP3_DELAY, 1152, 48000),
            second_split: SplitPoint::from_time_units(72 * KIB, 190 * 1152 - MP3_DELAY, 1152, 48000),
        },
        Fixture {
            path: "buffered-ranges/tone.flac",
            first_split: SplitPoint::from_time_units(32 * KIB, 82944, 4608, 48000),
            second_split: SplitPoint::from_time_units(68 * KIB, 216576, 4608, 48000),
        },
        // Opus times count from after the stream's pre-skip of 312 samples.
        Fixture {
            path: "buffered-ranges/tone_opus.ogg",
            first_split: SplitPoint::from_time_units(96 * KIB, 432000 - 312, 48000, 48000),
            second_split: SplitPoint::from_time_units(160 * KIB, 768000 - 312, 48000, 48000),
        },
        Fixture {
            path: "buffered-ranges/tone_flac.ogg",
            first_split: SplitPoint::from_time_units(96 * KIB, 322560, 46080, 44100),
            second_split: SplitPoint::from_time_units(160 * KIB, 552960, 46080, 44100),
        },
        Fixture {
            path: "buffered-ranges/tone_vorbis.ogg",
            first_split: SplitPoint::from_time_units(256 * KIB, 3333120, 45056, 44100),
            second_split: SplitPoint::from_time_units(320 * KIB, 4189184, 45056, 44100),
        },
        Fixture {
            path: "buffered-ranges/tone_vorbis.webm",
            first_split: SplitPoint::new(
                256 * KIB,
                webm_vorbis_duration(3096),
                Duration::from_milliseconds(74_884),
            ),
            second_split: SplitPoint::new(
                320 * KIB,
                Duration::from_milliseconds(74_884) + webm_vorbis_duration(657),
                Duration::from_milliseconds(94_853),
            ),
        },
        // Millisecond-rounded timestamps on reordered frames leave 1 ms holes between the samples' presentation
        // intervals, so these ranges only stay whole if the samples' availability decides them.
        Fixture {
            path: "buffered-ranges/ms_rounded_b_frames.mp4",
            first_split: SplitPoint::from_time_units(5236, 29040, 19008, 24000),
            second_split: SplitPoint::from_time_units(6614, 54072, 18000, 24000),
        },
    ]
}

#[test]
fn complete_files_are_fully_buffered() {
    for fixture in &fixtures() {
        expect_complete_file_is_fully_buffered(fixture);
    }
}

#[test]
fn disjoint_byte_ranges_produce_disjoint_time_ranges() {
    for fixture in &fixtures() {
        expect_disjoint_byte_ranges_produce_disjoint_time_ranges(fixture);
    }
}

#[test]
fn removing_inside_of_complete_file_produces_disjoint_time_ranges() {
    for fixture in &fixtures() {
        expect_removing_inside_of_complete_file_produces_disjoint_time_ranges(fixture);
    }
}

#[test]
fn removing_ends_of_complete_file_produces_middle_time_range() {
    for fixture in &fixtures() {
        expect_removing_ends_of_complete_file_produces_middle_time_range(fixture);
    }
}

// The media in these files starts 10 seconds into its timeline.
const LATE_START_FIXTURES: [&str; 2] = [
    "buffered-ranges/late_start_fragmented.mp4",
    "buffered-ranges/late_start.webm",
];

#[test]
fn late_starting_files_report_their_earliest_possible_position() {
    for path in LATE_START_FIXTURES {
        eprintln!("-- '{path}' earliest possible position --");
        let demuxer = create_demuxer(&create_complete_stream(&read_fixture(path)));
        assert_eq!(demuxer.earliest_possible_position(), Duration::from_seconds(10));
    }
}

#[test]
fn late_starting_files_are_buffered_from_zero() {
    let event_loop = ManuallyPumpedEventLoop::create();
    for path in LATE_START_FIXTURES {
        eprintln!("-- '{path}' buffered from zero --");
        let demuxer = create_demuxer(&create_complete_stream(&read_fixture(path)));
        let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());
        assert_eq!(ranges.size(), 1);
        assert_eq!(ranges[0].start, Duration::zero());
        assert!(ranges[0].end > Duration::from_milliseconds(11_990));
    }
}

#[test]
fn late_starting_file_without_its_first_fragment_is_buffered_from_its_next_keyframe() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let data = read_fixture("buffered-ranges/late_start_fragmented.mp4");
    let stream = create_complete_stream(&data);
    let demuxer = create_demuxer(&stream);
    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());

    // Remove the sample data of the first fragment, which holds the samples from 10 to 11 seconds.
    stream.remove_byte_range(946, 2853);
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| {
        !ranges.is_empty() && ranges[0].start != Duration::zero()
    });
    assert_eq!(ranges.size(), 1);
    assert_eq!(ranges[0].start, Duration::from_seconds(11));
    assert_eq!(ranges[0].end, Duration::from_seconds(12));
}

#[test]
fn scan_state_change_handler_fires_when_available_data_changes() {
    let event_loop = ManuallyPumpedEventLoop::create();

    let fixtures = fixtures();
    let fixture = &fixtures[0];
    let data = read_fixture(fixture.path);
    let stream = create_complete_stream(&data);
    let demuxer = create_demuxer(&stream);
    let _ = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| !ranges.is_empty());

    // Reaching the expected state at all proves the change handler fired for the removal.
    stream.remove_byte_range(fixture.first_split.byte as u64, fixture.second_split.byte as u64);
    let ranges = wait_for_buffered_ranges(&event_loop, &*demuxer, |ranges| ranges.size() == 2);
    assert_eq!(ranges.size(), 2);
}

#[test]
fn scan_state_reports_reached_end_of_stream() {
    let event_loop = ManuallyPumpedEventLoop::create();
    let fixtures = fixtures();
    let data = read_fixture(fixtures[0].path);

    let closed_full_demuxer = create_demuxer(&create_complete_stream(&data));
    let _ = wait_for_buffered_ranges(&event_loop, &*closed_full_demuxer, |ranges| !ranges.is_empty());
    assert!(closed_full_demuxer.scan_state().reached_end_of_stream);

    // A gap before the closing bytes does not move the end of the stream.
    let closed_disjoint_demuxer = create_demuxer(&create_disjoint_stream(
        &data,
        &fixtures[0].first_split,
        &fixtures[0].second_split,
    ));
    let _ = wait_for_buffered_ranges(&event_loop, &*closed_disjoint_demuxer, |ranges| ranges.size() == 2);
    assert!(closed_disjoint_demuxer.scan_state().reached_end_of_stream);

    // A size expectation from the fetch is not a confirmation that the stream's data has ended.
    let unclosed_stream = IncrementallyPopulatedStream::create_empty();
    unclosed_stream.set_expected_size(data.len() as u64);
    unclosed_stream.add_chunk_at(0, &data);
    let unclosed_demuxer = create_demuxer(&unclosed_stream);
    let _ = wait_for_buffered_ranges(&event_loop, &*unclosed_demuxer, |ranges| !ranges.is_empty());
    assert!(!unclosed_demuxer.scan_state().reached_end_of_stream);
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;

// A rate other than 1 scales the elapsed time as a floating point number.
const ROUNDING_TOLERANCE: Duration = Duration::from_microseconds(1);

fn expect_time_within(reader: &MediaTimeReader, at: MonotonicTime, earliest: Duration, latest: Duration) {
    let time = reader.time_state(at).time;
    assert!(time >= earliest, "{time} is before {earliest}");
    assert!(time <= latest, "{time} is after {latest}");
}

#[test]
fn monotonic_media_clock_advances_from_where_it_was_resumed_and_stops_where_it_was_paused() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let reader = clock.time_reader();
    let start = MonotonicTime::now();
    assert_eq!(
        reader.time_state(start + Duration::from_seconds(1)).time,
        Duration::zero()
    );
    assert!(!reader.time_state(start).is_advancing);

    // Pausing a clock that is not playing leaves it be.
    clock.pause();
    assert!(!reader.time_state(MonotonicTime::now()).is_advancing);

    let before_resuming = MonotonicTime::now();
    clock.resume();
    let after_resuming = MonotonicTime::now();
    assert!(reader.time_state(after_resuming).is_advancing);
    let resume_took = after_resuming - before_resuming;
    expect_time_within(
        &reader,
        after_resuming + Duration::from_seconds(1),
        Duration::from_seconds(1),
        Duration::from_seconds(1) + resume_took,
    );

    clock.pause();
    let paused_at = reader.time_state(MonotonicTime::now());
    assert!(!paused_at.is_advancing);
    assert_eq!(
        reader.time_state(MonotonicTime::now() + Duration::from_seconds(5)).time,
        paused_at.time
    );
}

#[test]
fn monotonic_media_clock_keeps_advancing_from_a_seek_while_playing() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let reader = clock.time_reader();

    clock.seek(Duration::from_seconds(10));
    let stopped = reader.time_state(MonotonicTime::now() + Duration::from_seconds(1));
    assert!(!stopped.is_advancing);
    assert_eq!(stopped.time, Duration::from_seconds(10));

    clock.resume();
    let before_seeking = MonotonicTime::now();
    clock.seek(Duration::from_seconds(2));
    let after_seeking = MonotonicTime::now();
    assert!(reader.time_state(after_seeking).is_advancing);
    expect_time_within(
        &reader,
        after_seeking + Duration::from_seconds(1),
        Duration::from_seconds(3),
        Duration::from_seconds(3) + (after_seeking - before_seeking),
    );
}

#[test]
fn monotonic_media_clock_changes_its_rate_from_where_it_is() {
    let clock = MonotonicMediaClock::try_create().unwrap();
    let reader = clock.time_reader();

    // A stopped clock takes its rate when it is resumed.
    clock.set_playback_rate(2.0);
    assert!(!reader.time_state(MonotonicTime::now()).is_advancing);
    let before_resuming = MonotonicTime::now();
    clock.resume();
    let after_resuming = MonotonicTime::now();
    let resume_took = after_resuming - before_resuming;
    expect_time_within(
        &reader,
        after_resuming + Duration::from_seconds(1),
        Duration::from_seconds(2) - ROUNDING_TOLERANCE,
        Duration::from_seconds(2) + resume_took + resume_took + ROUNDING_TOLERANCE,
    );

    clock.set_playback_rate(0.0);
    let held = reader.time_state(MonotonicTime::now());
    assert!(!held.is_advancing);
    assert_eq!(
        reader.time_state(MonotonicTime::now() + Duration::from_seconds(5)).time,
        held.time
    );

    clock.set_playback_rate(1.0);
    assert!(reader.time_state(MonotonicTime::now()).is_advancing);
}

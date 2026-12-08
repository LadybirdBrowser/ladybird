/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::math::clamp_to;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::tearable_atomic::Tearable;
use ak::time::Duration;
use std::mem::offset_of;

// A representation its codec refuses reads as the type's default value.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SharedMemoryDuration {
    seconds: i64,
    nanoseconds: u32,
    padding: u32,
}

impl SharedMemoryDuration {
    fn new(value: Duration) -> Self {
        let representation = value.to_shared_memory_representation();
        Self {
            seconds: representation.seconds,
            nanoseconds: representation.nanoseconds,
            padding: 0,
        }
    }

    fn value(&self) -> Duration {
        Duration::from_shared_memory_representation(DurationRepresentation {
            seconds: self.seconds,
            nanoseconds: self.nanoseconds,
        })
        .unwrap_or_default()
    }
}

const _: () = assert!(size_of::<SharedMemoryDuration>() == size_of::<DurationRepresentation>());
const _: () = assert!(align_of::<SharedMemoryDuration>() == align_of::<DurationRepresentation>());
const _: () = assert!(offset_of!(SharedMemoryDuration, seconds) == offset_of!(DurationRepresentation, seconds));
const _: () = assert!(offset_of!(SharedMemoryDuration, nanoseconds) == offset_of!(DurationRepresentation, nanoseconds));

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioBlockTiming {
    media_time_start: SharedMemoryDuration,
    media_time_duration: SharedMemoryDuration,
    first_frame_index: i64,
    frame_count: i64,
}

const _: () = assert!(size_of::<AudioBlockTiming>() == 48);
const _: () = assert!(align_of::<AudioBlockTiming>() == 8);
const _: () = assert!(offset_of!(AudioBlockTiming, media_time_start) == 0);
const _: () = assert!(offset_of!(AudioBlockTiming, media_time_duration) == 16);
const _: () = assert!(offset_of!(AudioBlockTiming, first_frame_index) == 32);
const _: () = assert!(offset_of!(AudioBlockTiming, frame_count) == 40);

// SAFETY: The fields leave no padding, and every bit pattern is valid for each.
unsafe impl Tearable for AudioBlockTiming {}

impl AudioBlockTiming {
    pub fn media_time_start(&self) -> Duration {
        self.media_time_start.value()
    }

    pub fn media_time_duration(&self) -> Duration {
        self.media_time_duration.value()
    }

    pub fn media_time_end(&self) -> Duration {
        self.media_time_start() + self.media_time_duration()
    }

    pub fn first_frame_index(&self) -> i64 {
        self.first_frame_index
    }

    pub fn frame_count(&self) -> i64 {
        self.frame_count
    }

    pub fn end_frame_index(&self) -> i64 {
        self.first_frame_index.saturating_add(self.frame_count)
    }

    pub fn contains_frame_index(&self, frame_index: i64) -> bool {
        frame_index >= self.first_frame_index() && frame_index < self.end_frame_index()
    }

    pub fn media_time_at_frame_index(&self, frame_index: i64) -> Duration {
        assert!(self.frame_count() > 0);
        if frame_index < self.first_frame_index() {
            let frame_offset = clamp_to::<u32, _>(self.first_frame_index().saturating_sub(frame_index));
            let block_frame_count = clamp_to::<u32, _>(self.frame_count());
            return self.media_time_start() - self.media_time_duration().scaled_by(frame_offset, block_frame_count);
        }
        if frame_index == self.first_frame_index() {
            return self.media_time_start();
        }
        if frame_index >= self.end_frame_index() {
            return self.media_time_end();
        }

        let frame_offset = clamp_to::<u32, _>(frame_index.saturating_sub(self.first_frame_index()));
        let block_frame_count = clamp_to::<u32, _>(self.frame_count());
        self.media_time_start() + self.media_time_duration().scaled_by(frame_offset, block_frame_count)
    }

    pub fn clear(&mut self) {
        self.media_time_start = SharedMemoryDuration::default();
        self.media_time_duration = SharedMemoryDuration::default();
        self.first_frame_index = 0;
        self.frame_count = 0;
    }

    pub fn initialize_at_media_time(&mut self, media_time_start: Duration, sample_rate: u32, frame_count: i64) {
        self.media_time_start = SharedMemoryDuration::new(media_time_start);
        self.first_frame_index = media_time_start.to_time_units(1, sample_rate);
        self.frame_count = frame_count;
        self.recalculate_media_duration_from_frame_count(sample_rate);
    }

    pub fn initialize_at_frame_index(&mut self, first_frame_index: i64, sample_rate: u32, frame_count: i64) {
        self.first_frame_index = first_frame_index;
        self.media_time_start = SharedMemoryDuration::new(Duration::from_time_units(first_frame_index, 1, sample_rate));
        self.frame_count = frame_count;
        self.recalculate_media_duration_from_frame_count(sample_rate);
    }

    pub fn set_frame_count(&mut self, sample_rate: u32, frame_count: i64) {
        self.frame_count = frame_count;
        self.recalculate_media_duration_from_frame_count(sample_rate);
    }

    pub fn set_first_frame_index(&mut self, first_frame_index: i64, sample_rate: u32) {
        self.first_frame_index = first_frame_index;
        self.media_time_start = SharedMemoryDuration::new(Duration::from_time_units(first_frame_index, 1, sample_rate));
    }

    pub fn set_media_time_start(&mut self, media_time_start: Duration) {
        self.media_time_start = SharedMemoryDuration::new(media_time_start);
    }

    pub fn set_media_time_duration(&mut self, media_time_duration: Duration) {
        assert!(!media_time_duration.is_negative());
        self.media_time_duration = SharedMemoryDuration::new(media_time_duration);
    }

    fn recalculate_media_duration_from_frame_count(&mut self, sample_rate: u32) {
        self.media_time_duration =
            SharedMemoryDuration::new(Duration::from_time_units(self.frame_count, 1, sample_rate));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_starts_where_its_first_frame_plays() {
        let mut timing = AudioBlockTiming::default();
        timing.initialize_at_frame_index(48000, 48000, 480);
        assert_eq!(timing.media_time_start(), Duration::from_seconds(1));
        assert_eq!(timing.media_time_duration(), Duration::from_milliseconds(10));
        assert_eq!(timing.media_time_end(), Duration::from_milliseconds(1010));
        assert_eq!(timing.first_frame_index(), 48000);
        assert_eq!(timing.end_frame_index(), 48480);
        assert!(timing.contains_frame_index(48000));
        assert!(!timing.contains_frame_index(48480));

        let mut same = AudioBlockTiming::default();
        same.initialize_at_media_time(Duration::from_seconds(1), 48000, 480);
        assert_eq!(same, timing);
    }

    #[test]
    fn frame_indices_map_to_media_time_within_and_around_a_block() {
        let mut timing = AudioBlockTiming::default();
        timing.initialize_at_frame_index(48000, 48000, 480);
        assert_eq!(timing.media_time_at_frame_index(48000), Duration::from_seconds(1));
        assert_eq!(
            timing.media_time_at_frame_index(48240),
            Duration::from_milliseconds(1005)
        );
        assert_eq!(
            timing.media_time_at_frame_index(47760),
            Duration::from_milliseconds(995)
        );
        assert_eq!(
            timing.media_time_at_frame_index(48480),
            Duration::from_milliseconds(1010)
        );
        assert_eq!(
            timing.media_time_at_frame_index(i64::MAX),
            Duration::from_milliseconds(1010)
        );
    }

    #[test]
    fn a_duration_that_was_never_written_by_this_code_reads_as_zero() {
        let mut timing = AudioBlockTiming::default();
        timing.initialize_at_frame_index(48000, 48000, 480);
        timing.media_time_start.nanoseconds = 1_000_000_000;
        assert_eq!(timing.media_time_start(), Duration::zero());
    }
}

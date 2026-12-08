/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoder_error::{DecoderErrorOr, is_stream_control_flow};
use crate::media_stream::{ByteRange, MediaStream, MediaStreamCursor};
use crate::time_ranges::BufferedRangesScan;
use ak::time::Duration;
use std::cmp::{max, min};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SampleDuration {
    pub sample_count: u32,
    pub sample_rate: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub position: usize,
    pub byte_size: usize,
    pub duration: SampleDuration,
}

impl Frame {
    pub fn end_position(&self) -> usize {
        self.position.wrapping_add(self.byte_size)
    }
}

// The frames of a container format, as everything a timeline needs of them.
pub trait FrameScanSource: Send + Sync {
    // Reads the frame at the position, skipping over bytes that head no frame.
    fn next_frame(&self, cursor: &mut dyn MediaStreamCursor, position: usize) -> DecoderErrorOr<Option<Frame>>;

    fn find_boundary_at_or_after(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        start_byte: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>>;
    fn find_boundary_at_or_before(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        target_byte: usize,
        lower_bound: usize,
        upper_bound: usize,
    ) -> DecoderErrorOr<Option<usize>>;
}

pub fn absorb_data_errors<T>(result: DecoderErrorOr<Option<T>>) -> DecoderErrorOr<Option<T>> {
    if let Err(error) = &result
        && !is_stream_control_flow(error.category())
    {
        return Ok(None);
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeekedPosition {
    pub byte_position: i64,
    pub timestamp: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DurationSource {
    Declared,
    Estimated,
}

// Divides every sample rate MPEG audio and AAC can carry, so that the duration of a frame is a whole
// number of ticks whichever of them a stream was encoded at.
const FRAME_DURATION_TIMEBASE: u64 = 28_224_000;

// A byte range of a stream whose frames have been walked, holding the time they were found to carry.
#[derive(Clone, Copy, Debug)]
struct ScannedByteRange {
    byte_start: usize,
    time_start: Duration,
    last_scanned_byte: usize,
    duration_in_ticks: u64,
}

#[derive(Clone, Copy, Debug)]
struct ByteTimePoint {
    byte: usize,
    time: Duration,
}

// The unwalked bytes between the end of walked frames and the next known point after them.
#[derive(Clone, Copy, Debug)]
struct Gap {
    start: ByteTimePoint,
    end: ByteTimePoint,
}

#[derive(Clone, Copy, Debug)]
struct FrameWalk {
    point: ByteTimePoint,
    spans_target: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ByteRate {
    ticks: u64,
    byte_count: u64,
}

// Either the point a seek lands on, or the gap it has to resync within.
enum TimestampLookup {
    ByteTimePoint(ByteTimePoint),
    Gap(Gap),
}

fn frame_duration_in_ticks(duration: &SampleDuration) -> u64 {
    u64::from(duration.sample_count)
        .wrapping_mul(FRAME_DURATION_TIMEBASE)
        .checked_div(u64::from(duration.sample_rate))
        .unwrap()
}

fn duration_from_ticks(ticks: u64) -> Duration {
    Duration::from_time_units(ticks as i64, 1, FRAME_DURATION_TIMEBASE as u32)
}

fn lower_bound_index<T, Needle: Copy>(haystack: &[T], needle: Needle, comparator: impl Fn(&T, Needle) -> i32) -> usize {
    let mut low: usize = 0;
    let mut high = haystack.len();

    while low < high {
        let middle = low.wrapping_add(high.wrapping_sub(low) / 2);

        if comparator(&haystack[middle], needle) < 0 {
            low = middle.wrapping_add(1);
        } else {
            high = middle;
        }
    }

    low
}

fn multiply_divide_would_overflow(multiplicand: u64, multiplier: u64, divisor: u64) -> bool {
    assert!(divisor != 0);
    let product = u128::from(multiplicand).wrapping_mul(u128::from(multiplier));
    (product >> 64) as u64 >= divisor
}

fn multiply_divide(multiplicand: u64, multiplier: u64, divisor: u64) -> u64 {
    assert!(!multiply_divide_would_overflow(multiplicand, multiplier, divisor));
    let product = u128::from(multiplicand).wrapping_mul(u128::from(multiplier));
    product.checked_div(u128::from(divisor)).unwrap() as u64
}

fn find_containing_byte_range(byte_ranges: &[ByteRange], byte_position: usize) -> Option<ByteRange> {
    let index = lower_bound_index(
        byte_ranges,
        byte_position,
        |range: &ByteRange, position: usize| {
            if range.end <= position { -1 } else { 1 }
        },
    );
    if index >= byte_ranges.len() || byte_position < byte_ranges[index].start {
        return None;
    }
    Some(byte_ranges[index])
}

struct State {
    duration: Duration,
    scanned_ranges: Vec<ScannedByteRange>,
}

// Maps byte positions onto timestamps by walking the frames of a stream. Between walked ranges, time runs at a rate
// the bytes are assumed to carry: the rate of the frames walked before the gap, or the average a declared duration
// gives the whole stream. Every range's start is derived from the ranges before it, so a range only moves when one
// of those grows, and the one being appended to never does.
pub struct FrameScanTimeline {
    frames: Box<dyn FrameScanSource>,

    first_frame_position: usize,
    duration_source: DurationSource,
    declared_byte_count: Option<usize>,
    declared_duration: Duration,

    mutex: Mutex<State>,
}

impl FrameScanTimeline {
    pub fn new(
        frames: Box<dyn FrameScanSource>,
        first_frame_position: usize,
        duration: Duration,
        duration_source: DurationSource,
        declared_byte_count: Option<usize>,
    ) -> Self {
        let timeline = Self {
            frames,
            first_frame_position,
            duration_source,
            declared_byte_count,
            declared_duration: duration,
            mutex: Mutex::new(State {
                duration,
                scanned_ranges: Vec::new(),
            }),
        };
        let origin_range = timeline.origin_range();
        timeline.mutex.lock().unwrap().scanned_ranges.push(origin_range);
        timeline
    }

    fn interpolate_timestamp_at_byte(byte: usize, left: &ByteTimePoint, right: &ByteTimePoint) -> Duration {
        if byte <= left.byte {
            return left.time;
        }
        if byte >= right.byte {
            return right.time;
        }
        if right.time <= left.time {
            return left.time;
        }

        let time_span_in_ticks = (right.time - left.time).to_time_units(1, FRAME_DURATION_TIMEBASE as u32) as u64;
        let ticks = multiply_divide(
            time_span_in_ticks,
            byte.wrapping_sub(left.byte) as u64,
            right.byte.wrapping_sub(left.byte) as u64,
        );
        left.time + duration_from_ticks(ticks)
    }

    // A timestamp at or past the right point lands on it rather than extrapolating beyond it.
    fn estimate_byte_for_timestamp(timestamp: Duration, left: &ByteTimePoint, right: &ByteTimePoint) -> usize {
        if timestamp >= right.time {
            return right.byte;
        }
        assert!(timestamp >= left.time);

        let mut estimated_byte = left.byte;
        if right.time > left.time && right.byte > left.byte {
            let numerator = (timestamp - left.time).to_time_units(1, FRAME_DURATION_TIMEBASE as u32);
            let denominator = (right.time - left.time).to_time_units(1, FRAME_DURATION_TIMEBASE as u32);
            if denominator > 0 {
                let byte_offset = multiply_divide(
                    right.byte.wrapping_sub(left.byte) as u64,
                    numerator as u64,
                    denominator as u64,
                );
                estimated_byte = left.byte.wrapping_add(byte_offset as usize);
            }
        }
        estimated_byte
    }

    fn scanned_start(range: &ScannedByteRange) -> ByteTimePoint {
        ByteTimePoint {
            byte: range.byte_start,
            time: range.time_start,
        }
    }

    fn scanned_endpoint(range: &ScannedByteRange) -> ByteTimePoint {
        ByteTimePoint {
            byte: range.last_scanned_byte,
            time: range.time_start + duration_from_ticks(range.duration_in_ticks),
        }
    }

    pub fn buffered_time_ranges(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        byte_ranges: &[ByteRange],
        file_size: Option<u64>,
    ) -> BufferedRangesScan {
        let mut state = self.mutex.lock().unwrap();
        self.update_scanned_ranges(&mut state, cursor, byte_ranges, file_size);

        let mut scan = BufferedRangesScan::default();
        for range in &state.scanned_ranges {
            scan.time_ranges
                .add_range(range.time_start, Self::scanned_endpoint(range).time, Duration::zero());
            if range.duration_in_ticks > 0 && range.byte_start >= byte_ranges.last().unwrap().start {
                scan.last_byte_range_has_samples = true;
            }
        }
        scan
    }

    pub fn duration(&self) -> Duration {
        let state = self.mutex.lock().unwrap();
        state.duration
    }

    pub fn seek_to_timestamp(
        &self,
        scanning_cursor: &mut dyn MediaStreamCursor,
        seek_cursor: &mut dyn MediaStreamCursor,
        stream: &dyn MediaStream,
        mut timestamp: Duration,
    ) -> DecoderErrorOr<SeekedPosition> {
        timestamp = max(timestamp, Duration::zero());

        let gap;
        {
            let mut state = self.mutex.lock().unwrap();
            let file_size = stream.expected_size();
            self.update_scanned_ranges(&mut state, scanning_cursor, &stream.available_byte_ranges(), file_size);

            let lookup = self.look_up_timestamp(&state, scanning_cursor, timestamp, file_size)?;
            match lookup {
                TimestampLookup::ByteTimePoint(landed) => return Ok(Self::seeked_position(&landed)),
                TimestampLookup::Gap(lookup_gap) => gap = lookup_gap,
            }
        }

        let estimated_byte = Self::estimate_byte_for_timestamp(timestamp, &gap.start, &gap.end);
        let resynced_frame_byte = self
            .frames
            .find_boundary_at_or_before(seek_cursor, estimated_byte, gap.start.byte, gap.end.byte)?
            .unwrap_or(gap.start.byte);

        // The resync above has blocked until the data at the target is available. Now that the data is available, the
        // frames walked by the scan may have a different bitrate than we expected. Walk the frames from an established
        // point until the target to determine the exact byte representing the target timestamp with the new data
        // present.
        let range;
        {
            let mut state = self.mutex.lock().unwrap();
            self.update_scanned_ranges(
                &mut state,
                scanning_cursor,
                &stream.available_byte_ranges(),
                stream.expected_size(),
            );
            range = Self::last_range_starting_at_or_before_byte(&state, resynced_frame_byte);
        }
        let Some(range) = range else {
            return Ok(Self::seeked_position(&ByteTimePoint {
                byte: resynced_frame_byte,
                time: Self::interpolate_timestamp_at_byte(resynced_frame_byte, &gap.start, &gap.end),
            }));
        };

        let walk = self.walk_to_timestamp(seek_cursor, &Self::walk_start_for(&range, timestamp), timestamp)?;
        Ok(Self::seeked_position(&walk.point))
    }

    fn seeked_position(point: &ByteTimePoint) -> SeekedPosition {
        SeekedPosition {
            byte_position: point.byte as i64,
            timestamp: point.time,
        }
    }

    fn origin_point(&self) -> ByteTimePoint {
        ByteTimePoint {
            byte: self.first_frame_position,
            time: Duration::zero(),
        }
    }

    fn origin_range(&self) -> ScannedByteRange {
        ScannedByteRange {
            byte_start: self.first_frame_position,
            time_start: Duration::zero(),
            last_scanned_byte: self.first_frame_position,
            duration_in_ticks: 0,
        }
    }

    fn add_walked_frames(rate: &mut ByteRate, range: &ScannedByteRange) {
        rate.byte_count = rate
            .byte_count
            .wrapping_add(range.last_scanned_byte.wrapping_sub(range.byte_start) as u64);
        rate.ticks = rate.ticks.wrapping_add(range.duration_in_ticks);
    }

    fn walked_rate(state: &State) -> ByteRate {
        let mut rate = ByteRate::default();
        for range in &state.scanned_ranges {
            Self::add_walked_frames(&mut rate, range);
        }
        rate
    }

    fn declared_byte_end(&self, file_size: Option<u64>) -> Option<usize> {
        if let Some(declared_byte_count) = self.declared_byte_count {
            return Some(self.first_frame_position.wrapping_add(declared_byte_count));
        }
        if let Some(file_size) = file_size {
            return Some(file_size as usize);
        }
        None
    }

    fn declared_rate(&self, file_size: Option<u64>) -> ByteRate {
        let byte_end = self.declared_byte_end(file_size);
        let Some(byte_end) = byte_end.filter(|byte_end| *byte_end > self.first_frame_position) else {
            return ByteRate::default();
        };
        ByteRate {
            ticks: self.declared_duration.to_time_units(1, FRAME_DURATION_TIMEBASE as u32) as u64,
            byte_count: byte_end.wrapping_sub(self.first_frame_position) as u64,
        }
    }

    // The rate the bytes of a gap are assumed to carry. Walked frames only inform it for a stream
    // whose duration was estimated; a declared duration gives every byte the stream's average.
    fn rate_for_gap(&self, state: &State, walked_before_gap: &ByteRate, file_size: Option<u64>) -> ByteRate {
        if self.duration_source == DurationSource::Declared {
            return self.declared_rate(file_size);
        }
        if walked_before_gap.byte_count > 0 {
            return *walked_before_gap;
        }
        let rate = Self::walked_rate(state);
        if rate.byte_count > 0 {
            return rate;
        }
        self.declared_rate(file_size)
    }

    fn gap_duration(byte_count: usize, rate: &ByteRate) -> Duration {
        if rate.byte_count == 0 {
            return Duration::zero();
        }
        if multiply_divide_would_overflow(rate.ticks, byte_count as u64, rate.byte_count) {
            return Duration::zero();
        }
        let ticks = multiply_divide(rate.ticks, byte_count as u64, rate.byte_count);
        duration_from_ticks(ticks)
    }

    fn last_scanned_endpoint(&self, state: &State) -> ByteTimePoint {
        let Some(last) = state.scanned_ranges.last() else {
            return self.origin_point();
        };
        Self::scanned_endpoint(last)
    }

    fn end_anchor(&self, state: &State, file_size: Option<u64>) -> Option<ByteTimePoint> {
        let file_size = file_size?;
        let last = self.last_scanned_endpoint(state);
        let end_byte = max(file_size as usize, last.byte);
        Some(ByteTimePoint {
            byte: end_byte,
            time: last.time
                + Self::gap_duration(
                    end_byte.wrapping_sub(last.byte),
                    &self.rate_for_gap(state, &Self::walked_rate(state), Some(file_size)),
                ),
        })
    }

    fn look_up_timestamp(
        &self,
        state: &State,
        cursor: &mut dyn MediaStreamCursor,
        target: Duration,
        file_size: Option<u64>,
    ) -> DecoderErrorOr<TimestampLookup> {
        let mut index = None;
        for (i, range) in state.scanned_ranges.iter().enumerate() {
            if range.time_start > target {
                break;
            }
            index = Some(i);
        }

        let mut scanned_end = self.origin_point();
        if let Some(index) = index {
            let walk = self.walk_to_timestamp(
                cursor,
                &Self::walk_start_for(&state.scanned_ranges[index], target),
                target,
            )?;
            if walk.spans_target {
                return Ok(TimestampLookup::ByteTimePoint(walk.point));
            }
            scanned_end = walk.point;
        }

        let next_index = match index {
            Some(index) => index.wrapping_add(1),
            None => 0,
        };
        let gap_end = if next_index < state.scanned_ranges.len() {
            Some(Self::scanned_start(&state.scanned_ranges[next_index]))
        } else {
            self.end_anchor(state, file_size)
        };

        let Some(gap_end) = gap_end.filter(|gap_end| scanned_end.byte < gap_end.byte) else {
            return Ok(TimestampLookup::ByteTimePoint(scanned_end));
        };
        Ok(TimestampLookup::Gap(Gap {
            start: scanned_end,
            end: gap_end,
        }))
    }

    fn last_range_starting_at_or_before_byte(state: &State, byte: usize) -> Option<ScannedByteRange> {
        let mut found = None;
        for range in &state.scanned_ranges {
            if range.byte_start > byte {
                break;
            }
            found = Some(*range);
        }
        found
    }

    fn walk_start_for(range: &ScannedByteRange, target: Duration) -> ByteTimePoint {
        let end = Self::scanned_endpoint(range);
        if target >= end.time {
            return end;
        }
        Self::scanned_start(range)
    }

    fn walk_to_timestamp(
        &self,
        cursor: &mut dyn MediaStreamCursor,
        start: &ByteTimePoint,
        target: Duration,
    ) -> DecoderErrorOr<FrameWalk> {
        let target_duration_in_ticks = (target - start.time).to_time_units(1, FRAME_DURATION_TIMEBASE as u32);
        let mut duration_in_ticks: u64 = 0;
        let mut position = start.byte;
        loop {
            let frame = self.frames.next_frame(cursor, position)?;
            let Some(frame) = frame else {
                break;
            };

            let frame_ticks = frame_duration_in_ticks(&frame.duration);
            if duration_in_ticks.wrapping_add(frame_ticks) as i64 > target_duration_in_ticks {
                return Ok(FrameWalk {
                    point: ByteTimePoint {
                        byte: frame.position,
                        time: start.time + duration_from_ticks(duration_in_ticks),
                    },
                    spans_target: true,
                });
            }
            duration_in_ticks = duration_in_ticks.wrapping_add(frame_ticks);
            position = frame.end_position();
        }
        Ok(FrameWalk {
            point: ByteTimePoint {
                byte: position,
                time: start.time + duration_from_ticks(duration_in_ticks),
            },
            spans_target: false,
        })
    }

    fn scan_frames_into_range(&self, cursor: &mut dyn MediaStreamCursor, range: &mut ScannedByteRange, limit: usize) {
        loop {
            let frame_or_error = self.frames.next_frame(cursor, range.last_scanned_byte);
            let Ok(Some(frame)) = frame_or_error else {
                break;
            };
            if frame.end_position() > limit {
                range.last_scanned_byte = min(frame.position, limit);
                break;
            }
            range.duration_in_ticks = range
                .duration_in_ticks
                .wrapping_add(frame_duration_in_ticks(&frame.duration));
            range.last_scanned_byte = frame.end_position();
        }
    }

    fn update_scanned_ranges(
        &self,
        state: &mut State,
        cursor: &mut dyn MediaStreamCursor,
        byte_ranges: &[ByteRange],
        file_size: Option<u64>,
    ) {
        Self::drop_ranges_whose_bytes_are_gone(state, byte_ranges);
        self.create_ranges_for_unscanned_bytes(state, cursor, byte_ranges);
        self.walk_ranges(state, cursor, byte_ranges);
        self.derive_range_times(state, file_size);
        state.duration = self.reported_duration(state, file_size);
    }

    fn drop_ranges_whose_bytes_are_gone(state: &mut State, byte_ranges: &[ByteRange]) {
        let mut i: usize = 0;
        while i < state.scanned_ranges.len() {
            let range = &mut state.scanned_ranges[i];
            let byte_range = find_containing_byte_range(byte_ranges, range.byte_start);
            let Some(byte_range) = byte_range else {
                state.scanned_ranges.remove(i);
                continue;
            };
            if range.last_scanned_byte > byte_range.end {
                range.last_scanned_byte = range.byte_start;
                range.duration_in_ticks = 0;
            }
            i = i.wrapping_add(1);
        }
    }

    // A range that walks up to the next one takes over its frames, so that contiguous bytes are
    // always one range.
    fn walk_ranges(&self, state: &mut State, cursor: &mut dyn MediaStreamCursor, byte_ranges: &[ByteRange]) {
        let mut i: usize = 0;
        while i < state.scanned_ranges.len() {
            let byte_range = find_containing_byte_range(byte_ranges, state.scanned_ranges[i].byte_start);
            assert!(byte_range.is_some());
            let byte_range = byte_range.unwrap();

            loop {
                let next_index = i.wrapping_add(1);
                let mut limit = byte_range.end;
                if next_index < state.scanned_ranges.len() {
                    limit = min(limit, state.scanned_ranges[next_index].byte_start);
                }
                self.scan_frames_into_range(cursor, &mut state.scanned_ranges[i], limit);

                if next_index >= state.scanned_ranges.len()
                    || state.scanned_ranges[i].last_scanned_byte < state.scanned_ranges[next_index].byte_start
                {
                    break;
                }

                let absorbed = state.scanned_ranges[next_index];
                let range = &mut state.scanned_ranges[i];
                range.duration_in_ticks = range.duration_in_ticks.wrapping_add(absorbed.duration_in_ticks);
                range.last_scanned_byte = absorbed.last_scanned_byte;
                state.scanned_ranges.remove(next_index);
            }
            i = i.wrapping_add(1);
        }
    }

    // Bytes ahead of the first range within them can arrive too, since a resync reads back from its target.
    fn create_ranges_for_unscanned_bytes(
        &self,
        state: &mut State,
        cursor: &mut dyn MediaStreamCursor,
        byte_ranges: &[ByteRange],
    ) {
        for byte_range in byte_ranges {
            let first_range_index = lower_bound_index(
                &state.scanned_ranges,
                byte_range.start,
                |range: &ScannedByteRange, position: usize| {
                    if range.byte_start < position { -1 } else { 1 }
                },
            );

            let search_start = max(byte_range.start, self.first_frame_position);
            let mut search_end = byte_range.end;
            if first_range_index < state.scanned_ranges.len() {
                search_end = min(search_end, state.scanned_ranges[first_range_index].byte_start);
            }
            if search_start >= search_end {
                continue;
            }

            let frame_boundary_or_error = self.frames.find_boundary_at_or_after(cursor, search_start, search_end);
            let Ok(Some(frame_boundary)) = frame_boundary_or_error else {
                continue;
            };

            let range = ScannedByteRange {
                byte_start: frame_boundary,
                time_start: Duration::zero(),
                last_scanned_byte: frame_boundary,
                duration_in_ticks: 0,
            };
            state.scanned_ranges.insert(first_range_index, range);
        }
    }

    fn derive_range_times(&self, state: &mut State, file_size: Option<u64>) {
        let mut previous_end = self.origin_point();
        let mut walked_before = ByteRate::default();
        for index in 0..state.scanned_ranges.len() {
            let rate = self.rate_for_gap(state, &walked_before, file_size);
            let range = &mut state.scanned_ranges[index];
            range.time_start =
                previous_end.time + Self::gap_duration(range.byte_start.wrapping_sub(previous_end.byte), &rate);
            previous_end = Self::scanned_endpoint(range);
            Self::add_walked_frames(&mut walked_before, range);
        }
    }

    fn reported_duration(&self, state: &State, file_size: Option<u64>) -> Duration {
        let last = self.last_scanned_endpoint(state);
        if self.duration_source == DurationSource::Estimated {
            let anchor = self.end_anchor(state, file_size);
            return match anchor {
                Some(anchor) => anchor.time,
                None => Duration::max(),
            };
        }

        let duration = max(self.declared_duration, last.time);
        let Some(file_size) = file_size else {
            return duration;
        };

        let described_byte_end = max(self.declared_byte_end(Some(file_size)).unwrap(), last.byte);
        if file_size <= described_byte_end as u64 {
            return duration;
        }
        duration
            + Self::gap_duration(
                (file_size as usize).wrapping_sub(described_byte_end),
                &self.declared_rate(Some(file_size)),
            )
    }
}

#[cfg(test)]
mod tests;

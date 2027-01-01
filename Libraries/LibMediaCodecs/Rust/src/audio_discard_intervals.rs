/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::time::Duration;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::coded_frame::CodedFrame;

struct Interval {
    start: Duration,
    end: Duration,
}

pub struct AudioDiscardIntervals {
    intervals: Vec<Interval>,
    expected_timestamp: Option<Duration>,
    output_end: Duration,
}

impl Default for AudioDiscardIntervals {
    fn default() -> Self {
        Self {
            intervals: Vec::new(),
            expected_timestamp: None,
            output_end: Duration::max(),
        }
    }
}

impl AudioDiscardIntervals {
    pub fn needs_flush_before(&self, frame: &CodedFrame) -> bool {
        // A container may omit padding from the last packet's duration.
        self.expected_timestamp
            .is_some_and(|end| self.output_end <= end || end != frame.presentation_timestamp())
    }

    pub fn register_frame(&mut self, frame: &CodedFrame) {
        let start = frame.presentation_timestamp();
        self.output_end = frame.output_window_end().max(start);
        // WebCodecs can supply packets without a duration.
        self.expected_timestamp =
            (!frame.duration().is_zero() || self.output_end <= start).then_some(start + frame.duration());
        if start < frame.presented_start_timestamp() {
            self.intervals.push(Interval {
                start,
                end: frame.presented_start_timestamp(),
            });
        }
    }

    pub fn frames_until_next_boundary(&self, block_start: Duration, sample_rate: u32, max_frame_count: usize) -> usize {
        let mut frame_count = max_frame_count;
        let mut limit_to_boundary = |boundary: Duration| {
            if boundary <= block_start {
                return;
            }
            // A boundary within half a frame of the block's start is at its start.
            let frames_until_boundary = (boundary - block_start).to_time_units(1, sample_rate);
            if frames_until_boundary <= 0 {
                return;
            }
            frame_count = frame_count.min(frames_until_boundary as usize);
        };
        if self.output_end != Duration::max() {
            limit_to_boundary(self.output_end);
        }
        for interval in &self.intervals {
            limit_to_boundary(interval.start);
            limit_to_boundary(interval.end);
        }
        frame_count
    }

    pub fn should_discard(&mut self, block: &AudioBlock) -> bool {
        let block_start = block.media_time_start();
        self.intervals.retain(|interval| interval.end > block_start);

        // Blocks don't cross boundaries, so the middle of their first frame decides which side of one they are on.
        let first_frame_middle = block_start
            + Duration::from_nanoseconds(i64::from(500_000_000u32.checked_div(block.sample_rate()).unwrap()));
        for interval in &self.intervals {
            if interval.start <= first_frame_middle && first_frame_middle < interval.end {
                return true;
            }
        }
        first_frame_middle >= self.output_end
    }

    pub fn clear(&mut self) {
        self.intervals.clear();
        self.expected_timestamp = None;
        self.output_end = Duration::max();
    }
}

#[cfg(test)]
pub(crate) mod tests;

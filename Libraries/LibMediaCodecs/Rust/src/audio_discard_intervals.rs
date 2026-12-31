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

// Tracks the decoded output of coded frames that must not be presented, so that audio decoders can drop it. Decoders
// limit each block to end at the next discard boundary, so that every block is either wholly discarded or kept.
#[derive(Default)]
pub struct AudioDiscardIntervals {
    intervals: Vec<Interval>,
}

impl AudioDiscardIntervals {
    pub fn add_intervals_for_frame(&mut self, frame: &CodedFrame) {
        let start = frame.presentation_timestamp();
        // The next packet bounds any padding whose length the container didn't specify.
        if let Some(last) = self.intervals.last_mut()
            && last.end == Duration::max()
        {
            if last.start >= start {
                self.intervals.pop();
            } else {
                last.end = start;
            }
        }
        if start < frame.presented_start_timestamp() {
            self.intervals.push(Interval {
                start,
                end: frame.presented_start_timestamp(),
            });
        }
        if frame.output_window_end() < Duration::max() {
            self.intervals.push(Interval {
                start: frame.output_window_end().max(start),
                end: Duration::max(),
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
        false
    }

    pub fn clear(&mut self) {
        self.intervals.clear();
    }
}

#[cfg(test)]
pub(crate) mod tests;

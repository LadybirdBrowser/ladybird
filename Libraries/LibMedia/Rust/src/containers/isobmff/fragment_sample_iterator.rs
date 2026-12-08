/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::containers::isobmff::boxes::{MovieFragment, SAMPLE_IS_NON_SYNC_SAMPLE};
use ak::time::Duration;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    pub track_id: u32,
    pub sample_description_index: u32,
    pub decode_timestamp: Duration,
    pub presentation_timestamp: Duration,
    pub duration: Duration,
    pub is_sync_sample: bool,
    pub data_position: usize,
    pub data_size: usize,
}

#[derive(Clone, Debug)]
pub struct FragmentSampleIterator {
    fragment: Arc<MovieFragment>,
    run_index: usize,
    sample_index: u32,
    decode_time: i64,
    data_position: usize,
}

impl FragmentSampleIterator {
    pub fn new(fragment: MovieFragment) -> Self {
        let mut iterator = Self {
            fragment: Arc::new(fragment),
            run_index: 0,
            sample_index: 0,
            decode_time: 0,
            data_position: 0,
        };
        iterator.enter_run();
        iterator
    }

    pub fn has_next(&self) -> bool {
        self.run_index < self.fragment.track_runs.len()
    }

    pub fn peek(&self) -> Sample {
        assert!(self.has_next());
        let run = &self.fragment.track_runs[self.run_index];
        let decode_time = self.decode_time.saturating_add(run.composition_to_presentation_offset);
        let presentation_time = decode_time.saturating_add(run.composition_time_offset_of_sample(self.sample_index));
        let presentation_end_time =
            presentation_time.saturating_add(i64::from(run.duration_of_sample(self.sample_index)));

        let presentation_timestamp = Duration::from_time_units(presentation_time, 1, run.timescale);
        let presentation_end = Duration::from_time_units(presentation_end_time, 1, run.timescale);

        Sample {
            track_id: run.track_id,
            sample_description_index: run.defaults.sample_description_index,
            decode_timestamp: Duration::from_time_units(decode_time, 1, run.timescale),
            presentation_timestamp,
            duration: presentation_end - presentation_timestamp,
            is_sync_sample: (run.flags_of_sample(self.sample_index) & SAMPLE_IS_NON_SYNC_SAMPLE) == 0,
            data_position: self.data_position,
            data_size: run.size_of_sample(self.sample_index) as usize,
        }
    }

    pub fn advance(&mut self) {
        assert!(self.has_next());
        let run = &self.fragment.track_runs[self.run_index];
        let (duration, size, sample_count) = (
            run.duration_of_sample(self.sample_index),
            run.size_of_sample(self.sample_index),
            run.sample_count,
        );
        self.decode_time = self.decode_time.saturating_add(i64::from(duration));
        self.data_position = self.data_position.wrapping_add(size as usize);
        self.sample_index = self.sample_index.wrapping_add(1);
        if self.sample_index < sample_count {
            return;
        }
        self.run_index = self.run_index.wrapping_add(1);
        self.sample_index = 0;
        self.enter_run();
    }

    fn enter_run(&mut self) {
        while self.run_index < self.fragment.track_runs.len()
            && self.fragment.track_runs[self.run_index].sample_count == 0
        {
            self.run_index = self.run_index.wrapping_add(1);
        }
        if !self.has_next() {
            return;
        }
        self.decode_time = self.fragment.track_runs[self.run_index].first_decode_time;
        self.data_position = self.fragment.track_runs[self.run_index].data_position;
    }
}

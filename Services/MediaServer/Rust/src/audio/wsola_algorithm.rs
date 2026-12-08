/*
 * Copyright 2012 The Chromium Authors
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-3-Clause
 */
// Source: chromium/media/filters/audio_renderer_algorithm.{h,cc}.

use crate::audio::audio_buffer::AudioBuffer;
use crate::audio::audio_ring_buffer::AudioRingBuffer;
use crate::audio::wsola_internals;
use ak::math::clamp_to;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;

const OLA_WINDOW_SIZE_MS: u64 = 20;
const WSOLA_SEARCH_INTERVAL_MS: u64 = 30;

fn window_size(sample_rate: u32) -> usize {
    let frame_count = (u64::from(sample_rate)
        .wrapping_mul(OLA_WINDOW_SIZE_MS)
        .wrapping_add(500))
        / 1000;
    frame_count.wrapping_add(frame_count & 1).max(2) as usize
}

fn search_interval(sample_rate: u32) -> usize {
    let frame_count = (u64::from(sample_rate)
        .wrapping_mul(WSOLA_SEARCH_INTERVAL_MS)
        .wrapping_add(500))
        / 1000;
    frame_count.max(1) as usize
}

fn copy_partial_frames(
    source: &AudioBuffer,
    source_offset: usize,
    frame_count: usize,
    destination_offset: usize,
    destination: &mut AudioBlock,
) {
    assert!(source.sample_specification() == destination.sample_specification());
    assert!(source_offset <= source.frame_count());
    assert!(frame_count <= source.frame_count().wrapping_sub(source_offset));
    assert!(destination_offset <= destination.frame_count());
    assert!(frame_count <= destination.frame_count().wrapping_sub(destination_offset));

    for channel in 0..usize::from(source.channel_count()) {
        let source_channel = &source.channel_data(channel)[source_offset..source_offset.wrapping_add(frame_count)];
        let destination_channel = &mut destination.channel_data_mut(channel)
            [destination_offset..destination_offset.wrapping_add(frame_count)];
        destination_channel.copy_from_slice(source_channel);
    }
}

pub struct WSOLAAlgorithm {
    sample_specification: SampleSpecification,

    audio_buffer: AudioRingBuffer,

    ola_window_size: usize,
    ola_hop_size: usize,
    num_candidate_blocks: usize,
    search_block_center_offset: usize,

    input_position_remainder: f32,
    search_block_index: i64,
    search_block_center_index: i64,
    target_block_index: i64,

    num_complete_frames: usize,

    wsola_output: AudioBuffer,

    ola_window: Vec<f32>,
    transition_window: Vec<f32>,

    optimal_block: AudioBuffer,
    search_block: AudioBuffer,
    target_block: AudioBuffer,
}

impl WSOLAAlgorithm {
    pub fn new(sample_specification: SampleSpecification) -> Self {
        let ola_window_size = window_size(sample_specification.sample_rate());
        let ola_hop_size = ola_window_size / 2;
        let num_candidate_blocks = search_interval(sample_specification.sample_rate());
        let search_block_center_offset = (num_candidate_blocks / 2).wrapping_add((ola_window_size / 2).wrapping_sub(1));
        let mut algorithm = Self {
            sample_specification,
            audio_buffer: AudioRingBuffer::new(sample_specification),
            ola_window_size,
            ola_hop_size,
            num_candidate_blocks,
            search_block_center_offset,
            input_position_remainder: 0.0f32,
            search_block_index: 0,
            search_block_center_index: 0,
            target_block_index: 0,
            num_complete_frames: 0,
            wsola_output: AudioBuffer::default(),
            ola_window: Vec::new(),
            transition_window: Vec::new(),
            optimal_block: AudioBuffer::default(),
            search_block: AudioBuffer::default(),
            target_block: AudioBuffer::default(),
        };

        assert!(algorithm.sample_specification.is_valid());

        algorithm.ola_window.resize(algorithm.ola_window_size, 0.0f32);
        wsola_internals::get_periodic_hanning_window(&mut algorithm.ola_window);

        algorithm
            .transition_window
            .resize(algorithm.ola_window_size.wrapping_mul(2), 0.0f32);
        wsola_internals::get_periodic_hanning_window(&mut algorithm.transition_window);

        algorithm.wsola_output =
            algorithm.create_buffer(algorithm.ola_window_size.wrapping_add(algorithm.ola_hop_size));

        algorithm.optimal_block = algorithm.create_buffer(algorithm.ola_window_size);
        algorithm.search_block = algorithm.create_buffer(
            algorithm
                .num_candidate_blocks
                .wrapping_add(algorithm.ola_window_size.wrapping_sub(1)),
        );
        algorithm.target_block = algorithm.create_buffer(algorithm.ola_window_size);
        algorithm
    }

    pub fn buffered_frames(&self) -> usize {
        self.audio_buffer.frame_count()
    }

    pub fn sample_specification(&self) -> &SampleSpecification {
        &self.sample_specification
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_specification.sample_rate()
    }

    pub fn channel_count(&self) -> u8 {
        self.sample_specification.channel_count()
    }

    pub fn ola_window_size(&self) -> usize {
        self.ola_window_size
    }

    fn create_buffer(&self, frame_count: usize) -> AudioBuffer {
        AudioBuffer::new(self.sample_specification, frame_count)
    }

    pub fn flush_buffers(&mut self) {
        self.audio_buffer.clear();

        self.input_position_remainder = 0.0f32;
        self.search_block_center_index = 0;
        self.search_block_index = 0;
        self.target_block_index = 0;
        self.num_complete_frames = 0;

        self.wsola_output.zero();
    }

    pub fn enqueue_buffer(&mut self, buffer_in: &AudioBlock) {
        assert!(*buffer_in.sample_specification() == self.sample_specification);
        self.audio_buffer.append(buffer_in);
    }

    pub fn mark_end_of_stream(&mut self, playback_rate: f32) {
        assert!(playback_rate > 0.0f32);
        let search_block_size = self
            .num_candidate_blocks
            .wrapping_add(self.ola_window_size.wrapping_sub(1));
        let padding = search_block_size
            .wrapping_add(self.ola_window_size)
            .wrapping_add(self.ola_hop_size);
        self.audio_buffer.append_silence(padding);
    }

    pub fn fill_buffer(
        &mut self,
        destination: &mut AudioBlock,
        destination_offset: usize,
        requested_frames: usize,
        playback_rate: f32,
    ) -> usize {
        if playback_rate == 0.0f32 {
            return 0;
        }
        assert!(playback_rate > 0.0f32);
        assert!(*destination.sample_specification() == self.sample_specification);

        let mut rendered_frames = 0usize;
        loop {
            rendered_frames = rendered_frames.wrapping_add(self.write_completed_frames_to(
                requested_frames.wrapping_sub(rendered_frames),
                destination_offset.wrapping_add(rendered_frames),
                destination,
            ));
            if !(rendered_frames < requested_frames && self.run_one_wsola_iteration(playback_rate)) {
                break;
            }
        }
        rendered_frames
    }

    fn can_perform_wsola(&self) -> bool {
        let search_block_size = self
            .num_candidate_blocks
            .wrapping_add(self.ola_window_size.wrapping_sub(1));
        let frames = self.audio_buffer.frame_count();
        self.target_block_index.wrapping_add(self.ola_window_size as i64) <= frames as i64
            && self.search_block_index.wrapping_add(search_block_size as i64) <= frames as i64
    }

    fn target_is_within_search_region(&self) -> bool {
        let search_block_size = self
            .num_candidate_blocks
            .wrapping_add(self.ola_window_size.wrapping_sub(1));
        self.target_block_index >= self.search_block_index
            && self.target_block_index.wrapping_add(self.ola_window_size as i64)
                <= self.search_block_index.wrapping_add(search_block_size as i64)
    }

    fn peek_audio_with_zero_prepend(
        audio_buffer: &AudioRingBuffer,
        mut read_offset_frames: i64,
        destination: &mut AudioBuffer,
    ) {
        let destination_frame_count = destination.frame_count();
        assert!(read_offset_frames <= (audio_buffer.frame_count() as i64).wrapping_sub(destination_frame_count as i64));

        let mut write_offset = 0usize;
        let mut frames_to_read = destination_frame_count;
        if read_offset_frames < 0 {
            let num_zero_frames_appended = (read_offset_frames as usize).wrapping_neg().min(frames_to_read);
            read_offset_frames = 0;
            frames_to_read = frames_to_read.wrapping_sub(num_zero_frames_appended);
            write_offset = num_zero_frames_appended;
            destination.zero_frames(0, num_zero_frames_appended);
        }
        if frames_to_read > 0 {
            audio_buffer.copy_frames_to_buffer(read_offset_frames as usize, frames_to_read, write_offset, destination);
        }
    }

    fn get_optimal_block(&mut self) {
        let mut optimal_index: i64;

        const EXCLUDE_INTERVAL_LENGTH_FRAMES: i64 = 160;

        if self.target_is_within_search_region() {
            optimal_index = self.target_block_index;
            Self::peek_audio_with_zero_prepend(&self.audio_buffer, optimal_index, &mut self.optimal_block);
        } else {
            Self::peek_audio_with_zero_prepend(&self.audio_buffer, self.target_block_index, &mut self.target_block);
            Self::peek_audio_with_zero_prepend(&self.audio_buffer, self.search_block_index, &mut self.search_block);
            let last_optimal = self
                .target_block_index
                .wrapping_sub(self.ola_hop_size as i64)
                .wrapping_sub(self.search_block_index);
            let exclude_interval_low = last_optimal.wrapping_sub(EXCLUDE_INTERVAL_LENGTH_FRAMES / 2);
            let exclude_interval_high = last_optimal.wrapping_add(EXCLUDE_INTERVAL_LENGTH_FRAMES / 2);
            let exclude_interval = wsola_internals::Interval {
                low: if exclude_interval_low <= 0 {
                    0
                } else {
                    exclude_interval_low as usize
                },
                high: if exclude_interval_high <= 0 {
                    0
                } else {
                    exclude_interval_high as usize
                },
            };

            optimal_index =
                wsola_internals::optimal_index(&self.search_block, &self.target_block, exclude_interval) as i64;

            optimal_index = optimal_index.wrapping_add(self.search_block_index);
            Self::peek_audio_with_zero_prepend(&self.audio_buffer, optimal_index, &mut self.optimal_block);

            for channel_index in 0..usize::from(self.sample_specification.channel_count()) {
                let optimal_channel = self.optimal_block.channel_data_mut(channel_index);
                let target_channel = self.target_block.channel_data(channel_index);
                let (optimal_window, target_window) = self.transition_window.split_at(self.ola_window_size);
                for (((optimal_sample, target_sample), optimal_weight), target_weight) in optimal_channel
                    [..self.ola_window_size]
                    .iter_mut()
                    .zip(&target_channel[..self.ola_window_size])
                    .zip(optimal_window)
                    .zip(&target_window[..self.ola_window_size])
                {
                    *optimal_sample = (*optimal_sample * optimal_weight) + (target_sample * target_weight);
                }
            }
        }

        self.target_block_index = optimal_index.wrapping_add(self.ola_hop_size as i64);
    }

    fn run_one_wsola_iteration(&mut self, playback_rate: f32) -> bool {
        if !self.can_perform_wsola() {
            return false;
        }

        self.get_optimal_block();

        for channel_index in 0..usize::from(self.sample_specification.channel_count()) {
            let optimal_channel = self.optimal_block.channel_data(channel_index);
            let output_channel = &mut self.wsola_output.channel_data_mut(channel_index)[self.num_complete_frames..];

            let (rising_window, falling_window) = self.ola_window.split_at(self.ola_hop_size);
            let (overlapped_output, new_output) = output_channel.split_at_mut(self.ola_hop_size);
            let (overlapped_optimal, new_optimal) = optimal_channel.split_at(self.ola_hop_size);
            for (((output_sample, optimal_sample), rising_weight), falling_weight) in overlapped_output
                .iter_mut()
                .zip(overlapped_optimal)
                .zip(rising_window)
                .zip(&falling_window[..self.ola_hop_size])
            {
                *output_sample *= falling_weight;
                *output_sample += optimal_sample * rising_weight;
            }

            new_output[..self.ola_hop_size].copy_from_slice(&new_optimal[..self.ola_hop_size]);
        }

        self.num_complete_frames = self.num_complete_frames.wrapping_add(self.ola_hop_size);
        let input_position_advance = (self.ola_hop_size as f32 * playback_rate) + self.input_position_remainder;
        let whole_input_frames = clamp_to::<i64, _>(input_position_advance);
        self.input_position_remainder = input_position_advance - whole_input_frames as f32;
        self.search_block_center_index = self.search_block_center_index.wrapping_add(whole_input_frames);
        self.search_block_index = self
            .search_block_center_index
            .wrapping_sub(self.search_block_center_offset as i64);
        self.remove_old_input_frames();
        true
    }

    fn remove_old_input_frames(&mut self) {
        let earliest_used_index = self.target_block_index.min(self.search_block_index);
        if earliest_used_index <= 0 {
            return;
        }

        self.audio_buffer.drop_front(earliest_used_index as usize);
        self.target_block_index = self.target_block_index.wrapping_sub(earliest_used_index);
        self.search_block_center_index = self.search_block_center_index.wrapping_sub(earliest_used_index);
        self.search_block_index = self.search_block_index.wrapping_sub(earliest_used_index);
    }

    fn write_completed_frames_to(
        &mut self,
        requested_frames: usize,
        destination_offset: usize,
        destination: &mut AudioBlock,
    ) -> usize {
        let rendered_frames = self.num_complete_frames.min(requested_frames);
        if rendered_frames == 0 {
            return 0;
        }

        copy_partial_frames(&self.wsola_output, 0, rendered_frames, destination_offset, destination);

        let frames_to_move = self.wsola_output.frame_count().wrapping_sub(rendered_frames);
        for channel_index in 0..usize::from(self.sample_specification.channel_count()) {
            let channel_data = self.wsola_output.channel_data_mut(channel_index);
            channel_data.copy_within(rendered_frames..rendered_frames.wrapping_add(frames_to_move), 0);
        }
        self.num_complete_frames = self.num_complete_frames.wrapping_sub(rendered_frames);
        rendered_frames
    }
}

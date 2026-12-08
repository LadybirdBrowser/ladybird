/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libaudio_rust::sample_specification::SampleSpecification;

#[derive(Default)]
pub struct AudioBuffer {
    sample_specification: SampleSpecification,
    frame_count: usize,
    data: Box<[f32]>,
}

impl AudioBuffer {
    pub fn new(sample_specification: SampleSpecification, frame_count: usize) -> Self {
        Self {
            sample_specification,
            frame_count,
            data: vec![0.0f32; frame_count.wrapping_mul(usize::from(sample_specification.channel_count()))]
                .into_boxed_slice(),
        }
    }

    pub fn sample_specification(&self) -> &SampleSpecification {
        &self.sample_specification
    }

    pub fn channel_count(&self) -> u8 {
        self.sample_specification.channel_count()
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn channel_data(&self, channel: usize) -> &[f32] {
        assert!(channel < usize::from(self.channel_count()));
        let start = channel.wrapping_mul(self.frame_count);
        &self.data[start..start.wrapping_add(self.frame_count)]
    }

    pub fn channel_data_mut(&mut self, channel: usize) -> &mut [f32] {
        assert!(channel < usize::from(self.channel_count()));
        let start = channel.wrapping_mul(self.frame_count);
        &mut self.data[start..start.wrapping_add(self.frame_count)]
    }

    pub fn zero(&mut self) {
        self.data.fill(0.0f32);
    }

    pub fn zero_frames(&mut self, starting_frame: usize, frame_count: usize) {
        assert!(starting_frame <= self.frame_count);
        assert!(frame_count <= self.frame_count.wrapping_sub(starting_frame));
        for channel in 0..usize::from(self.channel_count()) {
            for sample in &mut self.channel_data_mut(channel)[starting_frame..starting_frame.wrapping_add(frame_count)]
            {
                *sample = 0.0f32;
            }
        }
    }
}

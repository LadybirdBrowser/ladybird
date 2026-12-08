/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_buffer::AudioBuffer;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;

trait CopyDestination {
    fn sample_specification(&self) -> &SampleSpecification;
    fn channel_count(&self) -> u8;
    fn frame_count(&self) -> usize;
    fn channel_data_mut(&mut self, channel: usize) -> &mut [f32];
}

impl CopyDestination for AudioBlock {
    fn sample_specification(&self) -> &SampleSpecification {
        AudioBlock::sample_specification(self)
    }

    fn channel_count(&self) -> u8 {
        AudioBlock::channel_count(self)
    }

    fn frame_count(&self) -> usize {
        AudioBlock::frame_count(self)
    }

    fn channel_data_mut(&mut self, channel: usize) -> &mut [f32] {
        AudioBlock::channel_data_mut(self, channel)
    }
}

impl CopyDestination for AudioBuffer {
    fn sample_specification(&self) -> &SampleSpecification {
        AudioBuffer::sample_specification(self)
    }

    fn channel_count(&self) -> u8 {
        AudioBuffer::channel_count(self)
    }

    fn frame_count(&self) -> usize {
        AudioBuffer::frame_count(self)
    }

    fn channel_data_mut(&mut self, channel: usize) -> &mut [f32] {
        AudioBuffer::channel_data_mut(self, channel)
    }
}

pub struct AudioRingBuffer {
    sample_specification: SampleSpecification,
    data: Box<[f32]>,
    frame_capacity: usize,
    frame_count: usize,
    start_offset: usize,
}

impl AudioRingBuffer {
    pub fn new(sample_specification: SampleSpecification) -> Self {
        Self {
            sample_specification,
            data: Box::default(),
            frame_capacity: 0,
            frame_count: 0,
            start_offset: 0,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn clear(&mut self) {
        self.frame_count = 0;
        self.start_offset = 0;
    }

    fn ensure_capacity(&mut self, required_frame_capacity: usize) {
        if self.frame_capacity >= required_frame_capacity {
            return;
        }

        let new_frame_capacity = required_frame_capacity.max(self.frame_capacity.wrapping_mul(2).max(1));
        let mut new_data =
            vec![0.0f32; new_frame_capacity.wrapping_mul(usize::from(self.sample_specification.channel_count()))]
                .into_boxed_slice();
        for channel in 0..usize::from(self.sample_specification.channel_count()) {
            let new_channel_start = channel.wrapping_mul(new_frame_capacity);
            let new_channel = &mut new_data[new_channel_start..new_channel_start.wrapping_add(self.frame_count)];
            self.copy_channel_from_buffer(channel, 0, new_channel);
        }

        self.data = new_data;
        self.frame_capacity = new_frame_capacity;
        self.start_offset = 0;
    }

    fn channel_data_range(&self, channel: usize) -> std::ops::Range<usize> {
        let start = channel.wrapping_mul(self.frame_capacity);
        start..start.wrapping_add(self.frame_capacity)
    }

    fn copy_channel_to_buffer(&mut self, source: &[f32], channel: usize, destination_offset: usize) {
        assert!(channel < usize::from(self.sample_specification.channel_count()));
        assert!(destination_offset <= self.frame_capacity);
        assert!(source.len() <= self.frame_capacity.wrapping_sub(destination_offset));

        let write_offset = self
            .start_offset
            .wrapping_add(destination_offset)
            .checked_rem(self.frame_capacity)
            .unwrap();
        let first_chunk_size = source.len().min(self.frame_capacity.wrapping_sub(write_offset));
        let channel_range = self.channel_data_range(channel);
        let channel_data = &mut self.data[channel_range];
        channel_data[write_offset..write_offset.wrapping_add(first_chunk_size)]
            .copy_from_slice(&source[..first_chunk_size]);

        let second_chunk_size = source.len().wrapping_sub(first_chunk_size);
        if second_chunk_size > 0 {
            channel_data[..second_chunk_size].copy_from_slice(&source[first_chunk_size..]);
        }
    }

    fn copy_channel_from_buffer(&self, channel: usize, source_offset: usize, destination: &mut [f32]) {
        assert!(channel < usize::from(self.sample_specification.channel_count()));
        assert!(source_offset <= self.frame_count);
        assert!(destination.len() <= self.frame_count.wrapping_sub(source_offset));

        if destination.is_empty() {
            return;
        }

        let read_offset = self
            .start_offset
            .wrapping_add(source_offset)
            .checked_rem(self.frame_capacity)
            .unwrap();
        let first_chunk_size = destination.len().min(self.frame_capacity.wrapping_sub(read_offset));
        let channel_data = &self.data[self.channel_data_range(channel)];
        destination[..first_chunk_size]
            .copy_from_slice(&channel_data[read_offset..read_offset.wrapping_add(first_chunk_size)]);

        let second_chunk_size = destination.len().wrapping_sub(first_chunk_size);
        if second_chunk_size > 0 {
            destination[first_chunk_size..].copy_from_slice(&channel_data[..second_chunk_size]);
        }
    }

    fn zero_channel(&mut self, channel: usize, destination_offset: usize, frame_count: usize) {
        assert!(channel < usize::from(self.sample_specification.channel_count()));
        assert!(destination_offset <= self.frame_capacity);
        assert!(frame_count <= self.frame_capacity.wrapping_sub(destination_offset));

        let write_offset = self
            .start_offset
            .wrapping_add(destination_offset)
            .checked_rem(self.frame_capacity)
            .unwrap();
        let first_chunk_size = frame_count.min(self.frame_capacity.wrapping_sub(write_offset));
        let channel_range = self.channel_data_range(channel);
        let channel_data = &mut self.data[channel_range];
        for sample in &mut channel_data[write_offset..write_offset.wrapping_add(first_chunk_size)] {
            *sample = 0.0f32;
        }

        let second_chunk_size = frame_count.wrapping_sub(first_chunk_size);
        if second_chunk_size > 0 {
            for sample in &mut channel_data[..second_chunk_size] {
                *sample = 0.0f32;
            }
        }
    }

    pub fn append(&mut self, block: &AudioBlock) {
        assert!(*block.sample_specification() == self.sample_specification);
        if block.frame_count() == 0 {
            return;
        }

        let old_frame_count = self.frame_count;
        self.ensure_capacity(self.frame_count.wrapping_add(block.frame_count()));
        for channel in 0..usize::from(block.channel_count()) {
            self.copy_channel_to_buffer(block.channel_data(channel), channel, old_frame_count);
        }
        self.frame_count = self.frame_count.wrapping_add(block.frame_count());
    }

    pub fn append_silence(&mut self, frame_count: usize) {
        if frame_count == 0 {
            return;
        }

        let old_frame_count = self.frame_count;
        self.ensure_capacity(self.frame_count.wrapping_add(frame_count));
        for channel in 0..usize::from(self.sample_specification.channel_count()) {
            self.zero_channel(channel, old_frame_count, frame_count);
        }
        self.frame_count = self.frame_count.wrapping_add(frame_count);
    }

    pub fn drop_front(&mut self, frame_count: usize) {
        assert!(frame_count <= self.frame_count);
        if frame_count == 0 {
            return;
        }

        self.frame_count = self.frame_count.wrapping_sub(frame_count);
        if self.frame_count == 0 {
            self.start_offset = 0;
            return;
        }

        self.start_offset = self
            .start_offset
            .wrapping_add(frame_count)
            .checked_rem(self.frame_capacity)
            .unwrap();
    }

    fn copy_frames_to_impl<Destination: CopyDestination>(
        &self,
        source_offset: usize,
        frame_count: usize,
        destination_offset: usize,
        destination: &mut Destination,
    ) {
        assert!(*destination.sample_specification() == self.sample_specification);
        assert!(source_offset <= self.frame_count);
        assert!(frame_count <= self.frame_count.wrapping_sub(source_offset));
        assert!(destination_offset <= destination.frame_count());
        assert!(frame_count <= destination.frame_count().wrapping_sub(destination_offset));

        for channel in 0..usize::from(destination.channel_count()) {
            let destination_channel = &mut destination.channel_data_mut(channel)
                [destination_offset..destination_offset.wrapping_add(frame_count)];
            self.copy_channel_from_buffer(channel, source_offset, destination_channel);
        }
    }

    pub fn copy_frames_to_block(
        &self,
        source_offset: usize,
        frame_count: usize,
        destination_offset: usize,
        destination: &mut AudioBlock,
    ) {
        self.copy_frames_to_impl(source_offset, frame_count, destination_offset, destination);
    }

    pub fn copy_frames_to_buffer(
        &self,
        source_offset: usize,
        frame_count: usize,
        destination_offset: usize,
        destination: &mut AudioBuffer,
    ) {
        self.copy_frames_to_impl(source_offset, frame_count, destination_offset, destination);
    }
}

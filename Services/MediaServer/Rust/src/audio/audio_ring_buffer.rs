/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::audio_buffer::AudioBuffer;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use std::collections::VecDeque;

trait CopyDestination {
    fn sample_specification(&self) -> &SampleSpecification;
    fn frame_count(&self) -> usize;
    fn channel_data_mut(&mut self, channel: usize) -> &mut [f32];
}

impl CopyDestination for AudioBlock {
    fn sample_specification(&self) -> &SampleSpecification {
        AudioBlock::sample_specification(self)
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

    fn frame_count(&self) -> usize {
        AudioBuffer::frame_count(self)
    }

    fn channel_data_mut(&mut self, channel: usize) -> &mut [f32] {
        AudioBuffer::channel_data_mut(self, channel)
    }
}

pub struct AudioRingBuffer {
    sample_specification: SampleSpecification,
    channels: Vec<VecDeque<f32>>,
    frame_count: usize,
}

impl AudioRingBuffer {
    pub fn new(sample_specification: SampleSpecification) -> Self {
        Self {
            sample_specification,
            channels: vec![VecDeque::new(); usize::from(sample_specification.channel_count())],
            frame_count: 0,
        }
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub fn clear(&mut self) {
        for channel in &mut self.channels {
            channel.clear();
        }
        self.frame_count = 0;
    }

    pub fn append(&mut self, block: &AudioBlock) {
        assert!(*block.sample_specification() == self.sample_specification);
        for (channel_index, channel) in self.channels.iter_mut().enumerate() {
            channel.extend(block.channel_data(channel_index));
        }
        self.frame_count = self.frame_count.wrapping_add(block.frame_count());
    }

    pub fn append_silence(&mut self, frame_count: usize) {
        self.frame_count = self.frame_count.wrapping_add(frame_count);
        for channel in &mut self.channels {
            channel.resize(self.frame_count, 0.0f32);
        }
    }

    pub fn drop_front(&mut self, frame_count: usize) {
        assert!(frame_count <= self.frame_count);
        for channel in &mut self.channels {
            channel.drain(..frame_count);
        }
        self.frame_count = self.frame_count.wrapping_sub(frame_count);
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

        for (channel_index, channel) in self.channels.iter().enumerate() {
            let destination_channel = &mut destination.channel_data_mut(channel_index)
                [destination_offset..destination_offset.wrapping_add(frame_count)];
            let (front, back) = channel.as_slices();
            let front_start = source_offset.min(front.len());
            let front_end = source_offset.wrapping_add(frame_count).min(front.len());
            let back_start = source_offset.saturating_sub(front.len());
            let front = &front[front_start..front_end];
            let back = &back[back_start..back_start.wrapping_add(frame_count.wrapping_sub(front.len()))];
            destination_channel[..front.len()].copy_from_slice(front);
            destination_channel[front.len()..].copy_from_slice(back);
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

#[cfg(test)]
mod tests {
    use super::*;
    use libaudio_rust::channel_map::ChannelMap;

    fn specification() -> SampleSpecification {
        SampleSpecification::new(48_000, ChannelMap::stereo())
    }

    fn block(first_value: f32, frame_count: usize) -> AudioBlock {
        let mut block = AudioBlock::default();
        block.initialize_at_frame_index(specification(), 0, frame_count);
        for channel in 0..2 {
            for (index, sample) in block.channel_data_mut(channel).iter_mut().enumerate() {
                *sample = first_value + index as f32 + 1000.0 * channel as f32;
            }
        }
        block
    }

    fn frames(buffer: &AudioRingBuffer, source_offset: usize, frame_count: usize) -> [Vec<f32>; 2] {
        let mut destination = AudioBlock::default();
        destination.initialize_at_frame_index(specification(), 0, frame_count + 1);
        destination.channel_data_mut(0).fill(-1.0);
        destination.channel_data_mut(1).fill(-1.0);
        buffer.copy_frames_to_block(source_offset, frame_count, 1, &mut destination);
        assert_eq!(destination.channel_data(0)[0], -1.0);
        [
            destination.channel_data(0)[1..].to_vec(),
            destination.channel_data(1)[1..].to_vec(),
        ]
    }

    #[test]
    fn appended_frames_are_copied_out_in_order_for_each_channel() {
        let mut buffer = AudioRingBuffer::new(specification());
        assert_eq!(buffer.frame_count(), 0);
        buffer.append(&block(0.0, 4));
        buffer.append(&block(0.0, 0));
        buffer.append_silence(2);
        buffer.append_silence(0);
        assert_eq!(buffer.frame_count(), 6);
        assert_eq!(
            frames(&buffer, 0, 6),
            [
                vec![0.0, 1.0, 2.0, 3.0, 0.0, 0.0],
                vec![1000.0, 1001.0, 1002.0, 1003.0, 0.0, 0.0]
            ]
        );
        assert_eq!(frames(&buffer, 3, 2), [vec![3.0, 0.0], vec![1003.0, 0.0]]);
        assert_eq!(frames(&buffer, 6, 0), [vec![], vec![]]);
    }

    #[test]
    fn frames_are_copied_out_across_the_wrap_of_the_storage() {
        let mut buffer = AudioRingBuffer::new(specification());
        buffer.append(&block(0.0, 8));
        // Dropping and appending again and again moves the held frames around the storage, across its end.
        let mut next_value = 8.0;
        for _ in 0..20 {
            buffer.drop_front(3);
            buffer.drop_front(0);
            buffer.append(&block(next_value, 3));
            next_value += 3.0;
            assert_eq!(buffer.frame_count(), 8);
            let first_held = next_value - 8.0;
            for source_offset in 0..=8 {
                for frame_count in 0..=8 - source_offset {
                    let expected: Vec<f32> = (0..frame_count)
                        .map(|index| first_held + (source_offset + index) as f32)
                        .collect();
                    let expected_second: Vec<f32> = expected.iter().map(|sample| sample + 1000.0).collect();
                    assert_eq!(frames(&buffer, source_offset, frame_count), [expected, expected_second]);
                }
            }
        }
    }

    #[test]
    fn clearing_and_dropping_everything_leave_nothing_held() {
        let mut buffer = AudioRingBuffer::new(specification());
        buffer.append(&block(0.0, 5));
        buffer.drop_front(5);
        assert_eq!(buffer.frame_count(), 0);
        buffer.append(&block(7.0, 2));
        assert_eq!(frames(&buffer, 0, 2), [vec![7.0, 8.0], vec![1007.0, 1008.0]]);
        buffer.clear();
        assert_eq!(buffer.frame_count(), 0);
        buffer.append_silence(1);
        assert_eq!(frames(&buffer, 0, 1), [vec![0.0], vec![0.0]]);
    }

    #[test]
    #[should_panic]
    fn dropping_more_than_is_held_panics() {
        let mut buffer = AudioRingBuffer::new(specification());
        buffer.append(&block(0.0, 2));
        buffer.drop_front(3);
    }

    #[test]
    #[should_panic]
    fn copying_out_more_than_is_held_panics() {
        let mut buffer = AudioRingBuffer::new(specification());
        buffer.append(&block(0.0, 2));
        frames(&buffer, 1, 2);
    }
}

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio_block_timing::AudioBlockTiming;
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use std::mem::offset_of;

#[repr(C)]
#[derive(Clone)]
pub struct AudioBlock {
    sample_specification: SampleSpecification,
    timing: AudioBlockTiming,
    frame_count: usize,
    data: [f32; AudioBlock::SAMPLE_CAPACITY],
}

const _: () = assert!(size_of::<AudioBlock>() == 88 + AudioBlock::SAMPLE_CAPACITY * size_of::<f32>());
const _: () = assert!(align_of::<AudioBlock>() == 8);
const _: () = assert!(offset_of!(AudioBlock, sample_specification) == 0);
const _: () = assert!(offset_of!(AudioBlock, timing) == 32);
const _: () = assert!(offset_of!(AudioBlock, frame_count) == 80);
const _: () = assert!(offset_of!(AudioBlock, data) == 88);

impl Default for AudioBlock {
    fn default() -> Self {
        Self {
            sample_specification: SampleSpecification::default(),
            timing: AudioBlockTiming::default(),
            frame_count: 0,
            data: [0.0; Self::SAMPLE_CAPACITY],
        }
    }
}

pub struct AudioBlockPlacement {
    pub silent_frames: usize,
    pub source_offset: usize,
}

impl AudioBlock {
    pub fn placement_at(&self, next_frame: i64) -> AudioBlockPlacement {
        let first = self.first_frame_index();
        AudioBlockPlacement {
            silent_frames: clamp_to::<usize, _>(first.saturating_sub(next_frame)),
            source_offset: clamp_to::<usize, _>(next_frame.saturating_sub(first)).min(self.frame_count()),
        }
    }

    pub const SAMPLE_CAPACITY: usize = 4096;

    pub const fn max_frame_count(channel_count: usize) -> usize {
        assert!(channel_count > 0);
        Self::SAMPLE_CAPACITY.checked_div(channel_count).unwrap()
    }

    pub fn sample_specification(&self) -> &SampleSpecification {
        &self.sample_specification
    }

    pub fn timing(&self) -> &AudioBlockTiming {
        &self.timing
    }

    pub fn media_time_start(&self) -> Duration {
        self.timing.media_time_start()
    }

    pub fn media_time_duration(&self) -> Duration {
        self.timing.media_time_duration()
    }

    pub fn media_time_end(&self) -> Duration {
        self.timing.media_time_end()
    }

    pub fn contains_media_time(&self, timestamp: Duration) -> bool {
        timestamp >= self.media_time_start() && timestamp < self.media_time_end()
    }

    pub fn first_frame_index(&self) -> i64 {
        self.timing.first_frame_index()
    }

    pub fn end_frame_index(&self) -> i64 {
        self.timing.end_frame_index()
    }

    pub fn channel_data(&self, channel: usize) -> &[f32] {
        assert!(channel < usize::from(self.channel_count()));
        let start = channel.wrapping_mul(self.frame_capacity());
        &self.data[start..start.wrapping_add(self.frame_count)]
    }

    pub fn channel_data_mut(&mut self, channel: usize) -> &mut [f32] {
        assert!(channel < usize::from(self.channel_count()));
        let start = channel.wrapping_mul(self.frame_capacity());
        &mut self.data[start..start.wrapping_add(self.frame_count)]
    }

    pub fn all_channel_data_mut(&mut self) -> impl Iterator<Item = &mut [f32]> {
        let frame_capacity = self.frame_capacity().max(1);
        let frame_count = self.frame_count;
        let channel_count = usize::from(self.channel_count());
        self.data
            .chunks_mut(frame_capacity)
            .take(channel_count)
            .map(move |channel_data| &mut channel_data[..frame_count])
    }

    pub fn sample(&self, channel: usize, frame: usize) -> f32 {
        self.channel_data(channel)[frame]
    }

    pub fn set_sample(&mut self, channel: usize, frame: usize, sample: f32) {
        self.channel_data_mut(channel)[frame] = sample;
    }

    pub fn clear(&mut self) {
        self.sample_specification = SampleSpecification::default();
        self.timing.clear();
        self.frame_count = 0;
    }

    pub fn copy_from(&mut self, other: &AudioBlock) {
        self.sample_specification = other.sample_specification;
        self.timing = other.timing;
        self.frame_count = other.frame_count;
        self.data.copy_from_slice(&other.data);
    }

    pub fn initialize_at_media_time(
        &mut self,
        sample_specification: SampleSpecification,
        media_time_start: Duration,
        frame_count: usize,
    ) {
        assert!(sample_specification.is_valid());
        assert!(frame_count <= Self::max_frame_count(usize::from(sample_specification.channel_count())));
        self.sample_specification = sample_specification;
        self.frame_count = frame_count;
        self.timing
            .initialize_at_media_time(media_time_start, self.sample_rate(), clamp_to::<i64, _>(frame_count));
    }

    pub fn initialize_at_frame_index(
        &mut self,
        sample_specification: SampleSpecification,
        first_frame_index: i64,
        frame_count: usize,
    ) {
        assert!(sample_specification.is_valid());
        assert!(frame_count <= Self::max_frame_count(usize::from(sample_specification.channel_count())));
        self.sample_specification = sample_specification;
        self.frame_count = frame_count;
        self.timing
            .initialize_at_frame_index(first_frame_index, self.sample_rate(), clamp_to::<i64, _>(frame_count));
    }

    pub fn trim(&mut self, frame_count: usize) {
        assert!(frame_count <= self.frame_count);
        self.frame_count = frame_count;
        self.timing
            .set_frame_count(self.sample_rate(), clamp_to::<i64, _>(frame_count));
    }

    pub fn copy_to_interleaved(&self, destination: &mut [f32], source_frame_offset: usize) -> usize {
        assert!(!self.is_empty());
        let channels = usize::from(self.channel_count());
        assert!(destination.len().is_multiple_of(channels));

        let available_frames = self.frame_count();
        if source_frame_offset >= available_frames {
            return 0;
        }

        let frames_to_copy = destination
            .len()
            .checked_div(channels)
            .unwrap()
            .min(available_frames.wrapping_sub(source_frame_offset));
        for channel in 0..channels {
            let source_channel =
                &self.channel_data(channel)[source_frame_offset..source_frame_offset.wrapping_add(frames_to_copy)];
            for (frame, sample) in source_channel.iter().enumerate() {
                destination[frame.wrapping_mul(channels).wrapping_add(channel)] = *sample;
            }
        }
        frames_to_copy.wrapping_mul(channels)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_specification().sample_rate()
    }

    pub fn set_first_frame_index(&mut self, first_frame_index: i64) {
        assert!(!self.is_empty());
        self.timing.set_first_frame_index(first_frame_index, self.sample_rate());
    }

    pub fn set_media_time_start(&mut self, media_time_start: Duration) {
        assert!(!self.is_empty());
        self.timing.set_media_time_start(media_time_start);
    }

    pub fn set_media_time_duration(&mut self, media_time_duration: Duration) {
        assert!(!self.is_empty());
        self.timing.set_media_time_duration(media_time_duration);
    }

    pub fn is_empty(&self) -> bool {
        !self.sample_specification().is_valid()
    }

    pub fn sample_count(&self) -> usize {
        self.frame_count().wrapping_mul(usize::from(self.channel_count()))
    }

    pub fn channel_count(&self) -> u8 {
        self.sample_specification().channel_map().channel_count()
    }

    pub fn frame_count(&self) -> usize {
        self.frame_count
    }

    fn frame_capacity(&self) -> usize {
        if !self.is_empty() {
            return Self::max_frame_count(usize::from(self.channel_count()));
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libaudio_rust::channel_map::ChannelMap;

    #[test]
    fn placement_accounts_for_gaps_overlaps_and_expired_blocks() {
        let mut block = AudioBlock::default();
        block.initialize_at_frame_index(SampleSpecification::new(48000, ChannelMap::stereo()), 10, 5);
        for (next, gap, offset) in [(0, 10, 0), (10, 0, 0), (12, 0, 2), (15, 0, 5), (i64::MAX, 0, 5)] {
            let placement = block.placement_at(next);
            assert_eq!((placement.silent_frames, placement.source_offset), (gap, offset));
        }
    }

    #[test]
    fn channels_are_planar_and_interleave_on_request() {
        let mut block = AudioBlock::default();
        assert!(block.is_empty());
        assert_eq!(block.sample_count(), 0);

        block.initialize_at_frame_index(SampleSpecification::new(48000, ChannelMap::stereo()), 480, 3);
        assert!(!block.is_empty());
        assert_eq!(block.channel_count(), 2);
        assert_eq!(block.frame_count(), 3);
        assert_eq!(block.sample_count(), 6);
        assert_eq!(block.first_frame_index(), 480);
        assert_eq!(block.end_frame_index(), 483);
        assert_eq!(block.media_time_start(), Duration::from_milliseconds(10));
        assert!(block.contains_media_time(Duration::from_milliseconds(10)));
        assert!(!block.contains_media_time(block.media_time_end()));

        for frame in 0..3 {
            block.set_sample(0, frame, frame as f32);
            block.set_sample(1, frame, 10.0 + frame as f32);
        }
        assert_eq!(block.channel_data(0), [0.0, 1.0, 2.0]);
        assert_eq!(block.channel_data(1), [10.0, 11.0, 12.0]);
        assert_eq!(block.sample(1, 2), 12.0);

        let mut interleaved = [0.0; 6];
        assert_eq!(block.copy_to_interleaved(&mut interleaved, 0), 6);
        assert_eq!(interleaved, [0.0, 10.0, 1.0, 11.0, 2.0, 12.0]);
        let mut interleaved = [0.0; 4];
        assert_eq!(block.copy_to_interleaved(&mut interleaved, 2), 2);
        assert_eq!(interleaved, [2.0, 12.0, 0.0, 0.0]);
        assert_eq!(block.copy_to_interleaved(&mut interleaved, 3), 0);

        block.trim(1);
        assert_eq!(block.frame_count(), 1);
        assert_eq!(block.end_frame_index(), 481);

        block.clear();
        assert!(block.is_empty());
    }

    #[test]
    fn a_block_copied_from_another_holds_what_it_holds() {
        let mut block = AudioBlock::default();
        block.initialize_at_frame_index(SampleSpecification::new(48000, ChannelMap::stereo()), 480, 3);
        for frame in 0..3 {
            block.set_sample(0, frame, frame as f32);
            block.set_sample(1, frame, 10.0 + frame as f32);
        }

        let mut copy = AudioBlock::default();
        copy.initialize_at_frame_index(SampleSpecification::new(44100, ChannelMap::mono()), 0, 7);
        copy.copy_from(&block);
        assert_eq!(copy.sample_specification(), block.sample_specification());
        assert_eq!(copy.timing(), block.timing());
        assert_eq!(copy.frame_count(), 3);
        assert_eq!(copy.channel_data(0), [0.0, 1.0, 2.0]);
        assert_eq!(copy.channel_data(1), [10.0, 11.0, 12.0]);

        copy.copy_from(&AudioBlock::default());
        assert!(copy.is_empty());
    }

    #[test]
    fn a_block_holds_as_many_frames_as_its_channels_leave_room_for() {
        assert_eq!(AudioBlock::max_frame_count(1), 4096);
        assert_eq!(AudioBlock::max_frame_count(2), 2048);
        assert_eq!(AudioBlock::max_frame_count(6), 682);
    }
}

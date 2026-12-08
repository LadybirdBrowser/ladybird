/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::time_stretcher::TimeStretcher;
use crate::audio::wsola_algorithm::WSOLAAlgorithm;
use ak::error::{Error, ErrorOr};
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};

pub struct WSOLATimeStretcher {
    sample_specification: SampleSpecification,

    algorithm: Box<WSOLAAlgorithm>,

    rate: f32,

    first_input_frame_after_flush: i64,
    next_output_frame_index: i64,
    expected_next_input_media_frame: i64,
    input_frames_consumed_since_flush: i64,
    input_end_frame_at_eos: i64,
    media_frames_remainder: f32,

    eos_signalled: bool,
}

impl WSOLATimeStretcher {
    pub fn create(sample_specification: SampleSpecification) -> ErrorOr<Box<dyn TimeStretcher>> {
        if !sample_specification.is_valid() {
            return Err(Error::from_string_literal("Invalid sample specification"));
        }

        Ok(Box::new(Self {
            sample_specification,
            algorithm: Box::new(WSOLAAlgorithm::new(sample_specification)),
            rate: 1.0f32,
            first_input_frame_after_flush: 0,
            next_output_frame_index: 0,
            expected_next_input_media_frame: 0,
            input_frames_consumed_since_flush: 0,
            input_end_frame_at_eos: 0,
            media_frames_remainder: 0.0f32,
            eos_signalled: false,
        }))
    }

    fn output_chunk_frames(&self) -> usize {
        let frames_for_30ms = (u64::from(self.sample_specification.sample_rate())
            .wrapping_mul(30)
            .wrapping_add(500)
            / 1000) as usize;
        frames_for_30ms.clamp(
            1,
            AudioBlock::max_frame_count(usize::from(self.sample_specification.channel_count())),
        )
    }
}

impl TimeStretcher for WSOLATimeStretcher {
    fn preroll_frame_count(&self) -> i64 {
        (self.algorithm.ola_window_size() as f32 * self.rate).ceil() as i64
    }

    fn set_rate(&mut self, rate: f32) {
        assert!(rate.is_finite());
        assert!(rate > 0.0f32);
        self.rate = rate;
    }

    fn flush(&mut self, media_start_timestamp: Duration, output_start_frame_index: i64) {
        self.algorithm.flush_buffers();
        self.input_frames_consumed_since_flush = 0;
        self.input_end_frame_at_eos = 0;
        self.media_frames_remainder = 0.0f32;
        self.eos_signalled = false;

        let media_start_in_frames = media_start_timestamp.to_time_units(1, self.sample_specification.sample_rate());
        self.first_input_frame_after_flush = media_start_in_frames;
        self.next_output_frame_index = output_start_frame_index;
        self.expected_next_input_media_frame = media_start_in_frames;
    }

    fn push_block(&mut self, input: &AudioBlock) {
        assert!(!input.is_empty());
        assert!(*input.sample_specification() == self.sample_specification);

        let block_start = input.first_frame_index();
        let frame_count = input.frame_count();
        let mut frames_to_skip = 0usize;

        let mut gap = block_start.saturating_sub(self.expected_next_input_media_frame);
        if gap > 0 {
            let max_silence_chunk =
                AudioBlock::max_frame_count(usize::from(self.sample_specification.channel_count())) as i64;
            while gap > 0 {
                let chunk_frame_count = gap.min(max_silence_chunk) as usize;
                let mut silence = AudioBlock::default();
                silence.initialize_at_frame_index(
                    self.sample_specification,
                    self.expected_next_input_media_frame,
                    chunk_frame_count,
                );
                for channel_index in 0..usize::from(silence.channel_count()) {
                    let channel = silence.channel_data_mut(channel_index);
                    for sample in channel {
                        *sample = 0.0f32;
                    }
                }
                self.algorithm.enqueue_buffer(&silence);
                self.expected_next_input_media_frame =
                    self.expected_next_input_media_frame
                        .saturating_add(clamp_to::<i64, _>(chunk_frame_count));
                gap = gap.wrapping_sub(chunk_frame_count as i64);
            }
        } else if gap < 0 {
            frames_to_skip = (gap as usize).wrapping_neg().min(frame_count);
            if frames_to_skip == frame_count {
                self.expected_next_input_media_frame = self
                    .expected_next_input_media_frame
                    .max(block_start.saturating_add(clamp_to::<i64, _>(frame_count)));
                return;
            }
        }

        let frames_to_append = frame_count.wrapping_sub(frames_to_skip);
        let mut block_to_append = AudioBlock::default();
        block_to_append.initialize_at_frame_index(
            self.sample_specification,
            block_start.saturating_add(clamp_to::<i64, _>(frames_to_skip)),
            frames_to_append,
        );
        for channel_index in 0..usize::from(input.channel_count()) {
            let input_channel =
                &input.channel_data(channel_index)[frames_to_skip..frames_to_skip.wrapping_add(frames_to_append)];
            let output_channel = block_to_append.channel_data_mut(channel_index);
            output_channel.copy_from_slice(input_channel);
        }

        self.algorithm.enqueue_buffer(&block_to_append);
        self.expected_next_input_media_frame = block_start.saturating_add(clamp_to::<i64, _>(frame_count));
    }

    fn signal_end_of_stream(&mut self) {
        if self.eos_signalled {
            return;
        }
        self.input_end_frame_at_eos = self.expected_next_input_media_frame;
        self.eos_signalled = true;
        self.algorithm.mark_end_of_stream(self.rate);
    }

    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()> {
        let target_output_count = self.output_chunk_frames();

        into.initialize_at_frame_index(
            self.sample_specification,
            self.next_output_frame_index,
            target_output_count,
        );
        let rendered = self.algorithm.fill_buffer(into, 0, target_output_count, self.rate);

        if rendered == 0 {
            into.clear();
            if self.eos_signalled {
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            }
            return Err(DecoderError::with_description(
                DecoderErrorCategory::NeedsMoreInput,
                "Need more input",
            ));
        }

        into.trim(rendered);

        let media_start_in_frames = self
            .first_input_frame_after_flush
            .saturating_add(self.input_frames_consumed_since_flush);
        let mut media_duration_in_frames_fractional = (rendered as f32 * self.rate) + self.media_frames_remainder;
        if self.eos_signalled {
            if self.input_end_frame_at_eos < media_start_in_frames {
                into.clear();
                return Err(DecoderError::with_description(
                    DecoderErrorCategory::EndOfStream,
                    "End of stream",
                ));
            }
            let remaining_media_frames = self.input_end_frame_at_eos.wrapping_sub(media_start_in_frames) as f32;
            if media_duration_in_frames_fractional > remaining_media_frames {
                let remaining_output_frames_from_this_block = remaining_media_frames / self.rate;
                let frames_to_keep = rendered.min(remaining_output_frames_from_this_block as usize);
                if frames_to_keep == 0 {
                    into.clear();
                    return Err(DecoderError::with_description(
                        DecoderErrorCategory::EndOfStream,
                        "End of stream",
                    ));
                }
                into.trim(frames_to_keep);
                media_duration_in_frames_fractional = frames_to_keep as f32 * self.rate;
            }
        }

        let media_duration_in_frames = media_duration_in_frames_fractional as i64;

        into.set_media_time_start(Duration::from_time_units(
            media_start_in_frames,
            1,
            self.sample_specification.sample_rate(),
        ));
        into.set_media_time_duration(Duration::from_time_units(
            media_duration_in_frames,
            1,
            self.sample_specification.sample_rate(),
        ));

        self.next_output_frame_index = self
            .next_output_frame_index
            .saturating_add(clamp_to::<i64, _>(into.frame_count()));
        self.input_frames_consumed_since_flush = self
            .input_frames_consumed_since_flush
            .saturating_add(media_duration_in_frames);
        self.media_frames_remainder = media_duration_in_frames_fractional - media_duration_in_frames as f32;

        Ok(())
    }
}

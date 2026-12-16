/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::audio::time_stretcher::TimeStretcher;
use crate::audio::wsola_time_stretcher::WSOLATimeStretcher;
use ak::error::ErrorOr;
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::pipeline_status::{PipelineCheckpoint, PipelineStatus, PipelineWakeHandler, is_terminal};
use libmedia_rust::processors::audio_processor::AudioProcessor;
use libmedia_rust::producers::audio_producer::{AudioProducer, AudioProducerOutput};
use libmedia_rust::same_object::same_object;
use libmedia_rust::sinks::audio_sink::AudioSink;
use libmedia_rust::synchronized_wake_handler::SynchronizedWakeHandler;
use std::sync::{Arc, Mutex};

struct State {
    sample_specification: SampleSpecification,
    input: Option<Arc<dyn AudioProducer>>,

    playback_rate: f32,
    stretcher: Option<Box<dyn TimeStretcher>>,
    started: bool,

    next_output_frame: i64,
    next_emit_media_time: Duration,
    stretcher_reached_eos: bool,

    pending_block: AudioBlock,
    input_checkpoint: PipelineCheckpoint,
}

pub struct AudioTimeStretchProcessor {
    state: Mutex<State>,
    wake_handler: Arc<SynchronizedWakeHandler>,
}

impl AudioTimeStretchProcessor {
    pub fn create() -> Arc<AudioTimeStretchProcessor> {
        Arc::new(AudioTimeStretchProcessor {
            state: Mutex::new(State {
                sample_specification: SampleSpecification::default(),
                input: None,
                playback_rate: 1.0f32,
                stretcher: None,
                started: false,
                next_output_frame: 0,
                next_emit_media_time: Duration::zero(),
                stretcher_reached_eos: false,
                pending_block: AudioBlock::default(),
                input_checkpoint: 0,
            }),
            wake_handler: Arc::new(SynchronizedWakeHandler::new()),
        })
    }

    pub fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()> {
        let wake_handler = self.wake_handler.clone();
        input.set_wake_handler(Some(Box::new(move || {
            wake_handler.dispatch();
        })));

        let mut state = self.state.lock().unwrap();
        assert!(state.input.is_none());
        state.input = Some(input.clone());
        if state.sample_specification.is_valid() {
            if let Err(error) = input.set_output_sample_specification(state.sample_specification) {
                state.input = None;
                drop(state);
                input.set_wake_handler(None);
                return Err(error);
            }
            if state.started {
                input.start();
            }
        }
        Ok(())
    }

    pub fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        {
            let mut state = self.state.lock().unwrap();
            assert!(
                state
                    .input
                    .as_ref()
                    .is_some_and(|connected_input| same_object(connected_input, input))
            );
            state.input = None;
        }
        input.set_wake_handler(None);
    }

    pub fn seek(&self, timestamp: Duration) {
        self.seek_with_output_frame(timestamp, None);
    }

    pub fn seek_continuing_at_output_frame(&self, timestamp: Duration, output_frame_index: i64) {
        self.seek_with_output_frame(timestamp, Some(output_frame_index));
    }

    fn seek_with_output_frame(&self, timestamp: Duration, output_frame_index: Option<i64>) {
        {
            let mut state = self.state.lock().unwrap();
            assert!(state.sample_specification.is_valid());
            let target_frame = timestamp.to_time_units(1, state.sample_specification.sample_rate());
            Self::prime_stretcher_for_input_seek_while_locked(
                &mut state,
                target_frame,
                output_frame_index.unwrap_or(target_frame),
            );

            state.pending_block.clear();
            state.stretcher_reached_eos = false;

            if let Some(input) = &state.input {
                input.seek(state.next_emit_media_time);
                return;
            }
        }

        self.dispatch_wake();
    }

    pub fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        let mut state = self.state.lock().unwrap();
        if state.sample_specification == sample_specification {
            return Ok(());
        }
        if let Some(input) = &state.input {
            input.set_output_sample_specification(sample_specification)?;
        }
        state.sample_specification = sample_specification;
        state.stretcher = None;
        state.pending_block.clear();
        state.stretcher_reached_eos = false;
        Ok(())
    }

    pub fn start(&self) {
        let mut state = self.state.lock().unwrap();
        state.started = true;
        if let Some(input) = &state.input {
            input.start();
        }
    }

    pub fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.wake_handler.set(handler);
    }

    fn dispatch_wake(&self) {
        self.wake_handler.dispatch();
    }

    pub fn set_playback_rate(&self, rate: f32) {
        assert!(rate.is_finite());
        assert!(rate > 0.0f32);

        {
            let mut state = self.state.lock().unwrap();
            if state.playback_rate == rate {
                return;
            }
            state.playback_rate = rate;
        }

        // The new rate can change how much input a block needs, so let downstream pull again.
        self.dispatch_wake();
    }

    fn prime_stretcher_for_input_seek_while_locked(state: &mut State, target_frame: i64, output_frame: i64) {
        Self::ensure_stretcher_while_locked(state);
        let stretcher = state.stretcher.as_mut().unwrap();
        let prerolled_target_frame = target_frame.saturating_sub(stretcher.preroll_frame_count()).max(0);
        let actual_preroll_delta = target_frame.wrapping_sub(prerolled_target_frame);
        state.next_emit_media_time =
            Duration::from_time_units(prerolled_target_frame, 1, state.sample_specification.sample_rate());
        state.next_output_frame =
            output_frame.saturating_sub(clamp_to::<i64, _>(actual_preroll_delta as f32 / state.playback_rate));
        stretcher.flush(state.next_emit_media_time, state.next_output_frame);
    }

    fn ensure_stretcher_while_locked(state: &mut State) {
        if let Some(stretcher) = &mut state.stretcher {
            stretcher.set_rate(state.playback_rate);
            return;
        }
        assert!(state.sample_specification.is_valid());
        let stretcher = state
            .stretcher
            .insert(WSOLATimeStretcher::create(state.sample_specification).unwrap());
        stretcher.set_rate(state.playback_rate);
        stretcher.flush(state.next_emit_media_time, state.next_output_frame);
    }

    fn maybe_recover_from_stale_upstream_eos_while_locked(state: &mut State) {
        if !state.stretcher_reached_eos {
            return;
        }

        let mut input_status = PipelineStatus::Pending;
        state.input.as_ref().unwrap().peek(&mut |output| {
            input_status = output.status;
        });
        if is_terminal(input_status) {
            return;
        }

        state
            .stretcher
            .as_mut()
            .unwrap()
            .flush(state.next_emit_media_time, state.next_output_frame);
        state.stretcher_reached_eos = false;
    }

    fn input_is_suspended_while_locked(state: &mut State) -> bool {
        let Some(input) = &state.input else {
            return false;
        };
        if !state.sample_specification.is_valid() {
            return false;
        }
        let mut output_status = PipelineStatus::Pending;
        let mut output_checkpoint: PipelineCheckpoint = 0;
        input.peek(&mut |output| {
            output_status = output.status;
            output_checkpoint = output.checkpoint;
        });
        state.input_checkpoint = output_checkpoint;
        output_status == PipelineStatus::Suspended
    }

    fn produce_block_while_locked(state: &mut State) -> PipelineStatus {
        if state.input.is_none() || !state.sample_specification.is_valid() {
            return PipelineStatus::Pending;
        }

        assert!(state.playback_rate != 0.0f32);

        Self::ensure_stretcher_while_locked(state);
        Self::maybe_recover_from_stale_upstream_eos_while_locked(state);

        let State {
            sample_specification,
            input,
            stretcher,
            next_output_frame,
            next_emit_media_time,
            stretcher_reached_eos,
            pending_block: into,
            input_checkpoint,
            ..
        } = state;
        let input = input.as_ref().unwrap();
        let stretcher = stretcher.as_mut().unwrap();

        loop {
            let result = stretcher.retrieve_block(into);
            let error = match result {
                Ok(()) => {
                    *next_output_frame = into.end_frame_index();
                    *next_emit_media_time = into.media_time_end();
                    return PipelineStatus::HaveData;
                }
                Err(error) => error,
            };
            assert!(into.is_empty());
            if error.category() == DecoderErrorCategory::EndOfStream {
                *stretcher_reached_eos = true;
                return PipelineStatus::EndOfStream;
            }
            if error.category() != DecoderErrorCategory::NeedsMoreInput {
                return PipelineStatus::Error;
            }

            let mut output_status = PipelineStatus::Pending;
            let mut output_checkpoint: PipelineCheckpoint = 0;
            input.peek(&mut |output| {
                output_status = output.status;
                output_checkpoint = output.checkpoint;
                if output.status == PipelineStatus::HaveData {
                    let block = output.block.unwrap();
                    assert!(*block.sample_specification() == *sample_specification);
                    stretcher.push_block(block);
                }
            });
            *input_checkpoint = output_checkpoint;
            if output_status == PipelineStatus::EndOfStream {
                stretcher.signal_end_of_stream();
                *stretcher_reached_eos = false;
                continue;
            }
            if output_status != PipelineStatus::HaveData {
                return output_status;
            }
            input.consume();
        }
    }

    pub fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        let mut state = self.state.lock().unwrap();
        let mut status = PipelineStatus::HaveData;
        if Self::input_is_suspended_while_locked(&mut state) {
            state.pending_block.clear();
            status = PipelineStatus::Suspended;
        } else if state.pending_block.is_empty() {
            status = Self::produce_block_while_locked(&mut state);
        }
        if !state.pending_block.is_empty() {
            status = PipelineStatus::HaveData;
        }
        let block = if state.pending_block.is_empty() {
            None
        } else {
            Some(&state.pending_block)
        };
        callback(AudioProducerOutput {
            block,
            status,
            checkpoint: state.input_checkpoint,
        });
    }

    pub fn consume(&self) {
        let mut state = self.state.lock().unwrap();
        state.pending_block.clear();
    }
}

impl Drop for AudioTimeStretchProcessor {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(input) = &state.input {
            input.set_wake_handler(None);
        }
    }
}

impl MediaPipelineNode for AudioTimeStretchProcessor {}

impl AudioProducer for AudioTimeStretchProcessor {
    fn start(&self) {
        AudioTimeStretchProcessor::start(self);
    }

    fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        AudioTimeStretchProcessor::set_output_sample_specification(self, sample_specification)
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        AudioTimeStretchProcessor::peek(self, callback);
    }

    fn consume(&self) {
        AudioTimeStretchProcessor::consume(self);
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        AudioTimeStretchProcessor::set_wake_handler(self, handler);
    }

    fn seek(&self, timestamp: Duration) {
        AudioTimeStretchProcessor::seek(self, timestamp);
    }

    fn seek_continuing_at_output_frame(&self, timestamp: Duration, output_frame_index: i64) {
        AudioTimeStretchProcessor::seek_continuing_at_output_frame(self, timestamp, output_frame_index);
    }

    fn set_playback_rate(&self, rate: f32) {
        AudioTimeStretchProcessor::set_playback_rate(self, rate);
    }
}

impl AudioSink for AudioTimeStretchProcessor {
    fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()> {
        AudioTimeStretchProcessor::connect_input(self, input)
    }

    fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        AudioTimeStretchProcessor::disconnect_input(self, input);
    }

    fn seek(&self, timestamp: Duration) {
        AudioTimeStretchProcessor::seek(self, timestamp);
    }
}

impl AudioProcessor for AudioTimeStretchProcessor {}

#[cfg(test)]
pub(crate) mod tests;

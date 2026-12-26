/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::error::{Error, ErrorOr};
use ak::time::Duration;
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::pipeline_status::{
    PipelineCheckpoint, PipelineStatus, PipelineWakeHandler, select_combined_pipeline_status,
};
use libmedia_rust::processors::audio_processor::AudioProcessor;
use libmedia_rust::producers::audio_producer::{AudioProducer, AudioProducerOutput};
use libmedia_rust::same_object::same_object;
use libmedia_rust::sinks::audio_sink::AudioSink;
use libmedia_rust::synchronized_wake_handler::SynchronizedWakeHandler;
use std::sync::{Arc, Mutex, Weak};

struct InputMixingData {
    current_block: AudioBlock,
    next_frame: i64,
    last_status: PipelineStatus,
    last_checkpoint: PipelineCheckpoint,
}

impl Default for InputMixingData {
    fn default() -> Self {
        Self {
            current_block: AudioBlock::default(),
            next_frame: 0,
            last_status: PipelineStatus::Pending,
            last_checkpoint: 0,
        }
    }
}

struct Input {
    producer: Arc<dyn AudioProducer>,
    input_data: InputMixingData,
}

fn input_index(inputs: &[Input], input: &Arc<dyn AudioProducer>) -> Option<usize> {
    inputs
        .iter()
        .position(|existing_input| same_object(&existing_input.producer, input))
}

struct State {
    sample_specification: SampleSpecification,
    inputs: Vec<Input>,
    next_frame_to_write: i64,
    playback_rate: f32,
    started: bool,

    output_block: AudioBlock,
}

pub struct AudioMixer {
    weak_self: Weak<AudioMixer>,
    event_loop: EventLoopHandle,
    state: Mutex<State>,
    wake_handler: Arc<SynchronizedWakeHandler>,
}

impl AudioMixer {
    pub fn create(event_loop: EventLoopHandle) -> Arc<AudioMixer> {
        Arc::new_cyclic(|weak_self| AudioMixer {
            weak_self: weak_self.clone(),
            event_loop,
            state: Mutex::new(State {
                sample_specification: SampleSpecification::default(),
                inputs: Vec::new(),
                next_frame_to_write: 0,
                playback_rate: 1.0f32,
                started: false,
                output_block: AudioBlock::default(),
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
        assert!(input_index(&state.inputs, input).is_none());
        state.inputs.push(Input {
            producer: input.clone(),
            input_data: InputMixingData::default(),
        });
        if state.sample_specification.is_valid() {
            if let Err(error) = input.set_output_sample_specification(state.sample_specification) {
                self.remove_input_while_locked(&mut state, input);
                drop(state);
                input.set_wake_handler(None);
                return Err(error);
            }
            input.set_playback_rate(state.playback_rate);
            input.seek(Self::mix_head_timestamp(&state));
            if state.started {
                input.start();
            }
        }
        Ok(())
    }

    pub fn has_input(&self, input: &Arc<dyn AudioProducer>) -> bool {
        input_index(&self.state.lock().unwrap().inputs, input).is_some()
    }

    pub fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        {
            let mut state = self.state.lock().unwrap();
            assert!(input_index(&state.inputs, input).is_some());
            self.remove_input_while_locked(&mut state, input);
        }
        input.set_wake_handler(None);
    }

    fn remove_input_while_locked(&self, state: &mut State, input: &Arc<dyn AudioProducer>) {
        if let Some(index) = input_index(&state.inputs, input) {
            state.inputs.remove(index);
        }
        // Removing an input can change what we can mix; wake downstream so it re-pulls.
        if let Some(this) = self.weak_self.upgrade() {
            self.event_loop.deferred_invoke(move || {
                this.dispatch_wake();
            });
        }
    }

    pub fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        let mut failed_inputs: Vec<Arc<dyn AudioProducer>> = Vec::new();
        let mut error: Option<Error> = None;
        {
            let mut state = self.state.lock().unwrap();
            if state.sample_specification == sample_specification {
                return Ok(());
            }

            for input in &state.inputs {
                if let Err(result_error) = input.producer.set_output_sample_specification(sample_specification) {
                    failed_inputs.push(input.producer.clone());
                    error = Some(result_error);
                }
            }

            if error.is_some() {
                let previous_sample_specification = state.sample_specification;
                for input in &state.inputs {
                    let accepted = !failed_inputs
                        .iter()
                        .any(|failed_input| same_object(failed_input, &input.producer));
                    if !accepted || !previous_sample_specification.is_valid() {
                        continue;
                    }
                    if input
                        .producer
                        .set_output_sample_specification(previous_sample_specification)
                        .is_err()
                    {
                        failed_inputs.push(input.producer.clone());
                        continue;
                    }
                    input.producer.seek(Self::mix_head_timestamp(&state));
                }
            } else {
                if !state.output_block.is_empty() {
                    state.next_frame_to_write = state.output_block.first_frame_index();
                }
                let mut timestamp = Duration::zero();
                if state.sample_specification.is_valid() {
                    timestamp = Self::mix_head_timestamp(&state);
                }
                state.sample_specification = sample_specification;
                state.next_frame_to_write = timestamp.to_time_units(1, sample_specification.sample_rate());
                state.output_block.clear();

                for input in &state.inputs {
                    input.producer.seek(timestamp);
                }
            }

            for failed_input in &failed_inputs {
                self.remove_input_while_locked(&mut state, failed_input);
            }
        }

        for failed_input in &failed_inputs {
            failed_input.set_wake_handler(None);
        }

        if let Some(error) = error {
            return Err(error);
        }
        Ok(())
    }

    pub fn start(&self) {
        let mut state = self.state.lock().unwrap();
        state.started = true;
        for input in &state.inputs {
            input.producer.start();
        }
    }

    pub fn sample_specification(&self) -> SampleSpecification {
        self.state.lock().unwrap().sample_specification
    }

    pub fn set_playback_rate(&self, rate: f32) {
        let mut state = self.state.lock().unwrap();
        if state.playback_rate == rate {
            return;
        }
        for input in &state.inputs {
            input.producer.set_playback_rate(rate);
        }
        state.playback_rate = rate;
    }

    fn mix_head_timestamp(state: &State) -> Duration {
        Duration::from_time_units(state.next_frame_to_write, 1, state.sample_specification.sample_rate())
    }

    pub fn seek(&self, timestamp: Duration) {
        let mut state = self.state.lock().unwrap();
        if !state.sample_specification.is_valid() {
            return;
        }

        state.next_frame_to_write = timestamp.to_time_units(1, state.sample_specification.sample_rate());
        state.output_block.clear();

        let next_frame_to_write = state.next_frame_to_write;
        for input in &mut state.inputs {
            input.input_data.current_block.clear();
            input.input_data.next_frame = next_frame_to_write;
            input.input_data.last_status = PipelineStatus::Pending;
        }

        if state.inputs.is_empty() {
            if let Some(this) = self.weak_self.upgrade() {
                self.event_loop.deferred_invoke(move || {
                    this.dispatch_wake();
                });
            }
            return;
        }

        for input in &state.inputs {
            input.producer.seek(timestamp);
        }
    }

    pub fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        self.wake_handler.set(handler);
    }

    fn dispatch_wake(&self) {
        self.wake_handler.dispatch();
    }

    pub fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        let mut state = self.state.lock().unwrap();
        assert!(state.sample_specification.is_valid());
        let mut status = PipelineStatus::HaveData;
        if Self::any_input_is_suspended_while_locked(&mut state) {
            Self::drop_buffered_data_while_locked(&mut state);
            status = PipelineStatus::Suspended;
        } else if state.output_block.is_empty() {
            status = Self::mix_into_output_block_while_locked(&mut state);
        }
        if !state.output_block.is_empty() {
            status = PipelineStatus::HaveData;
        }
        let checkpoint = Self::oldest_input_checkpoint_while_locked(&state);
        let block = if state.output_block.is_empty() {
            None
        } else {
            Some(&state.output_block)
        };
        callback(AudioProducerOutput {
            block,
            status,
            checkpoint,
        });
    }

    pub fn consume(&self) {
        let mut state = self.state.lock().unwrap();
        state.output_block.clear();
    }

    fn any_input_is_suspended_while_locked(state: &mut State) -> bool {
        for input in &mut state.inputs {
            let mut output_status = PipelineStatus::Pending;
            let mut output_checkpoint: PipelineCheckpoint = 0;
            input.producer.peek(&mut |output| {
                output_status = output.status;
                output_checkpoint = output.checkpoint;
            });
            // A mix stops at the first input with nothing to mix, so the status of every other input is taken here. An
            // input whose block is still being mixed keeps the status it had when the block was taken.
            if input.input_data.current_block.is_empty() {
                input.input_data.last_status = output_status;
            }
            input.input_data.last_checkpoint = output_checkpoint;
            if output_status == PipelineStatus::Suspended {
                return true;
            }
        }
        false
    }

    fn oldest_input_checkpoint_while_locked(state: &State) -> PipelineCheckpoint {
        state
            .inputs
            .iter()
            .map(|input| input.input_data.last_checkpoint)
            .min()
            .unwrap_or(0)
    }

    fn drop_buffered_data_while_locked(state: &mut State) {
        state.output_block.clear();
        for input in &mut state.inputs {
            input.input_data.current_block.clear();
        }
    }

    fn mix_into_output_block_while_locked(state: &mut State) -> PipelineStatus {
        let channel_count = usize::from(state.sample_specification.channel_count());
        let max_frame_count = AudioBlock::max_frame_count(channel_count);

        let buffer_start_frame = state.next_frame_to_write;
        let checked_frames_end_cap = buffer_start_frame.checked_add(max_frame_count as i64);
        // A seek to the end of representable time has no frames left to mix.
        let Some(frames_end_cap) = checked_frames_end_cap else {
            Self::drop_buffered_data_while_locked(state);
            return PipelineStatus::EndOfStream;
        };

        let mut combined_status_after_mix = PipelineStatus::EndOfStream;
        let mut latest_mixed_frame = frames_end_cap;
        let mut latest_frame_containing_data = buffer_start_frame;

        for input in &mut state.inputs {
            input.input_data.next_frame = buffer_start_frame;
        }

        let sample_specification = state.sample_specification;
        state
            .output_block
            .initialize_at_frame_index(sample_specification, buffer_start_frame, max_frame_count);
        for channel in 0..channel_count {
            state.output_block.channel_data_mut(channel).fill(0.0f32);
        }

        loop {
            let mix_target = state
                .inputs
                .iter()
                .enumerate()
                .filter(|(_, input)| input.input_data.next_frame < frames_end_cap)
                .min_by_key(|(_, input)| input.input_data.next_frame);
            let Some((mix_target_index, _)) = mix_target else {
                break;
            };
            let State {
                inputs, output_block, ..
            } = &mut *state;
            let Input { producer, input_data } = &mut inputs[mix_target_index];

            let current_block = &mut input_data.current_block;

            let current_block_is_usable = 'usable: {
                if current_block.is_empty() {
                    break 'usable false;
                }
                if *current_block.sample_specification() != sample_specification {
                    break 'usable false;
                }
                if current_block.end_frame_index() <= input_data.next_frame {
                    break 'usable false;
                }
                true
            };

            if !current_block_is_usable {
                current_block.clear();
                let mut output_status = PipelineStatus::Pending;
                let mut output_checkpoint: PipelineCheckpoint = 0;
                producer.peek(&mut |output| {
                    output_status = output.status;
                    output_checkpoint = output.checkpoint;
                    if output.status == PipelineStatus::HaveData {
                        current_block.copy_from(output.block.unwrap());
                    }
                });
                input_data.last_status = output_status;
                input_data.last_checkpoint = output_checkpoint;
                if output_status == PipelineStatus::Suspended {
                    Self::drop_buffered_data_while_locked(state);
                    return PipelineStatus::Suspended;
                }
                if output_status == PipelineStatus::EndOfStream {
                    input_data.next_frame = frames_end_cap;
                    continue;
                }
                if output_status != PipelineStatus::HaveData {
                    break;
                }
                assert!(!input_data.current_block.is_empty());
                producer.consume();
                continue;
            }

            let first_frame_offset = current_block.first_frame_index();
            if first_frame_offset >= frames_end_cap {
                input_data.next_frame = frames_end_cap;
                continue;
            }

            let next_frame = input_data.next_frame.max(first_frame_offset);

            assert!(next_frame >= first_frame_offset);
            let frame_index_in_block = next_frame.wrapping_sub(first_frame_offset) as usize;
            assert!(frame_index_in_block < current_block.frame_count());

            assert!(next_frame >= buffer_start_frame);
            let frame_index_in_buffer = next_frame.wrapping_sub(buffer_start_frame) as usize;
            assert!(frame_index_in_buffer < max_frame_count);

            assert!(current_block.frame_count() >= frame_index_in_block);
            let mut frames_to_write = current_block.frame_count().wrapping_sub(frame_index_in_block);
            frames_to_write = frames_to_write.min(max_frame_count.wrapping_sub(frame_index_in_buffer));
            assert!(frames_to_write > 0);
            assert!(frame_index_in_buffer.wrapping_add(frames_to_write) <= max_frame_count);

            for channel in 0..channel_count {
                let input_channel = &current_block.channel_data(channel)
                    [frame_index_in_block..frame_index_in_block.wrapping_add(frames_to_write)];
                let output_channel = &mut output_block.channel_data_mut(channel)
                    [frame_index_in_buffer..frame_index_in_buffer.wrapping_add(frames_to_write)];
                for (output_sample, input_sample) in output_channel.iter_mut().zip(input_channel) {
                    *output_sample += *input_sample;
                }
            }

            input_data.next_frame = next_frame.wrapping_add(frames_to_write as i64);
            latest_frame_containing_data = latest_frame_containing_data.max(input_data.next_frame);
        }

        for input in &state.inputs {
            latest_mixed_frame = latest_mixed_frame.min(input.input_data.next_frame);
            combined_status_after_mix =
                select_combined_pipeline_status(combined_status_after_mix, input.input_data.last_status);
        }

        assert!(latest_mixed_frame >= buffer_start_frame);
        if combined_status_after_mix == PipelineStatus::EndOfStream {
            if latest_frame_containing_data > buffer_start_frame {
                let frame_count = latest_frame_containing_data.wrapping_sub(buffer_start_frame) as usize;
                state.output_block.trim(frame_count);
                state.next_frame_to_write = state.next_frame_to_write.wrapping_add(frame_count as i64);
                return PipelineStatus::HaveData;
            }
            state.output_block.clear();
            return PipelineStatus::EndOfStream;
        }

        let frame_count = latest_mixed_frame.wrapping_sub(buffer_start_frame) as usize;

        if frame_count == 0 {
            state.output_block.clear();
            if combined_status_after_mix == PipelineStatus::HaveData {
                combined_status_after_mix = PipelineStatus::Pending;
            }
            assert!(combined_status_after_mix != PipelineStatus::EndOfStream);
            return combined_status_after_mix;
        }

        state.output_block.trim(frame_count);
        state.next_frame_to_write = state.next_frame_to_write.wrapping_add(frame_count as i64);
        PipelineStatus::HaveData
    }
}

impl Drop for AudioMixer {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        for input in &state.inputs {
            input.producer.set_wake_handler(None);
        }
    }
}

impl MediaPipelineNode for AudioMixer {}

impl AudioProducer for AudioMixer {
    fn start(&self) {
        AudioMixer::start(self);
    }

    fn set_output_sample_specification(&self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        AudioMixer::set_output_sample_specification(self, sample_specification)
    }

    fn peek(&self, callback: &mut dyn FnMut(AudioProducerOutput<'_>)) {
        AudioMixer::peek(self, callback);
    }

    fn consume(&self) {
        AudioMixer::consume(self);
    }

    fn set_wake_handler(&self, handler: Option<PipelineWakeHandler>) {
        AudioMixer::set_wake_handler(self, handler);
    }

    fn seek(&self, timestamp: Duration) {
        AudioMixer::seek(self, timestamp);
    }

    fn set_playback_rate(&self, rate: f32) {
        AudioMixer::set_playback_rate(self, rate);
    }
}

impl AudioSink for AudioMixer {
    fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()> {
        AudioMixer::connect_input(self, input)
    }

    fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        AudioMixer::disconnect_input(self, input);
    }

    fn seek(&self, timestamp: Duration) {
        AudioMixer::seek(self, timestamp);
    }
}

impl AudioProcessor for AudioMixer {}

#[cfg(test)]
pub(crate) mod tests;

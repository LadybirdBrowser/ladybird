/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::sinks::audio_output_factory::AudioOutputFactory;
use crate::sinks::swap_ring::SwapRing;
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::playback_stream::{OutputState, PlaybackStream};
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::media_time::MediaTimeReader;
use libmedia_rust::pipeline_status::{PipelineCheckpoint, PipelineStateChangeHandler, PipelineStatus};
use libmedia_rust::playback_debug_info::AudioOutputDebugInfo;
use libmedia_rust::producers::audio_producer::AudioProducer;
use libmedia_rust::same_object::same_object;
use libmedia_rust::sinks::audio_output_sink::{AudioOutputErrorHandler, AudioOutputSink};
use libmedia_rust::sinks::audio_sink::AudioSink;
use libmedia_rust::synchronized_wake_handler::HandlerSlot;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

const BLOCK_QUEUE_CAPACITY: usize = 4;
// The output's clock and the playback's run at slightly different rates. Up to this far apart, the output is nudged
// back into step one frame per buffer, which no one can hear, and past it the output jumps to where the clock is.
const MAXIMUM_NUDGED_DRIFT: Duration = Duration::from_milliseconds(20);
const DRIFT_TOLERANCE: Duration = Duration::from_milliseconds(1);

struct LockedOutputThreadData {
    input: Option<Arc<dyn AudioProducer>>,
    playback_stream: Option<Arc<dyn PlaybackStream>>,
    sample_specification: SampleSpecification,
    // A reader keeps track of the time it last read, so each thread has its own.
    time_reader: MediaTimeReader,
    pull_thread_time_reader: MediaTimeReader,

    blocks: SwapRing<Box<AudioBlock>, BLOCK_QUEUE_CAPACITY>,
    // The frame on the playback's timeline that the output plays next. Unset until the clock first moves, and after
    // a seek or a pause, so that it is taken from the clock again.
    next_frame_to_play: Option<i64>,

    // A seek ID of zero means the input has yet to be seeked to where playback is. The IDs come from a count that is
    // never reset, so that what an earlier input gave can't pass for a later seek's.
    seek_id: u32,
    last_seek_id: u32,
    input_seek_in_flight: bool,
    waiting_for_upstream_data: bool,
    input_is_suspended: bool,
    // Set to the input's checkpoint once it has reached its end, which is reported when the queue has played out.
    end_of_input_checkpoint: Option<PipelineCheckpoint>,
    // Where the last audio written to the output ends on the playback's timeline. The end waits for the clock to pass
    // it, which is when that audio has been heard.
    written_audio_end: Option<Duration>,
    should_exit: bool,

    last_reported_status: PipelineStatus,
    last_reported_checkpoint: PipelineCheckpoint,
}

struct OutputThreadData {
    sink: Weak<LiveAudioSink>,
    main_thread_event_loop: EventLoopHandle,

    mutex: Mutex<LockedOutputThreadData>,
    condition: Condvar,
}

impl OutputThreadData {
    fn new(sink: Weak<LiveAudioSink>, main_thread_event_loop: EventLoopHandle, time_reader: MediaTimeReader) -> Self {
        Self {
            sink,
            main_thread_event_loop,
            mutex: Mutex::new(LockedOutputThreadData {
                input: None,
                playback_stream: None,
                sample_specification: SampleSpecification::default(),
                time_reader: time_reader.clone(),
                pull_thread_time_reader: time_reader,
                blocks: SwapRing::new(),
                next_frame_to_play: None,
                seek_id: 0,
                last_seek_id: 0,
                input_seek_in_flight: false,
                waiting_for_upstream_data: false,
                input_is_suspended: false,
                end_of_input_checkpoint: None,
                written_audio_end: None,
                should_exit: false,
                last_reported_status: PipelineStatus::Pending,
                last_reported_checkpoint: 0,
            }),
            condition: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LockedOutputThreadData> {
        self.mutex.lock().unwrap()
    }

    fn signal_while_locked(&self) {
        self.condition.notify_all();
    }

    fn clear_queue_while_locked(data: &mut LockedOutputThreadData) {
        data.blocks.clear();
    }

    fn report_status_while_locked(
        self: &Arc<Self>,
        data: &mut LockedOutputThreadData,
        status: PipelineStatus,
        checkpoint: PipelineCheckpoint,
        seek_id: u32,
    ) {
        if status == data.last_reported_status && checkpoint == data.last_reported_checkpoint {
            return;
        }
        data.last_reported_status = status;
        data.last_reported_checkpoint = checkpoint;
        let output_thread_data = self.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            if output_thread_data.lock().seek_id != seek_id {
                return;
            }
            let Some(sink) = output_thread_data.sink.upgrade() else {
                return;
            };
            if let Some(on_state_changed) = sink.on_state_changed.lock().unwrap().as_mut() {
                on_state_changed(status, checkpoint);
            }
        });
    }

    fn can_pull_while_locked(data: &LockedOutputThreadData) -> bool {
        if data.input.is_none() || data.seek_id == 0 {
            return false;
        }
        if data.input_seek_in_flight || data.input_is_suspended {
            return false;
        }
        !data.waiting_for_upstream_data && !data.blocks.is_full()
    }

    // When audio resumes after a pause, the input first gives the whole pause as silence. Were that queued, the output
    // would let go of only a queue of it per buffer, and what follows would be late by the time its turn came.
    fn output_has_got_past_while_locked(data: &LockedOutputThreadData, block: &AudioBlock) -> bool {
        *block.sample_specification() == data.sample_specification
            && data
                .next_frame_to_play
                .is_some_and(|next_frame| block.end_frame_index() <= next_frame)
    }

    fn run(self: &Arc<Self>) {
        let mut block = Box::<AudioBlock>::default();
        loop {
            let input;
            let seek_id;
            {
                let mut locker = self.lock();
                loop {
                    let data = &mut *locker;
                    // The output wakes this thread for each buffer, so the end is reported soon after the last audio
                    // has been heard.
                    let written_audio_has_been_heard = data.written_audio_end.is_none_or(|written_audio_end| {
                        data.pull_thread_time_reader.current_time() >= written_audio_end
                    });
                    if let Some(end_of_input_checkpoint) = data.end_of_input_checkpoint
                        && data.blocks.is_empty()
                        && written_audio_has_been_heard
                    {
                        let seek_id = data.seek_id;
                        self.report_status_while_locked(
                            data,
                            PipelineStatus::EndOfStream,
                            end_of_input_checkpoint,
                            seek_id,
                        );
                    }
                    if data.should_exit || Self::can_pull_while_locked(data) {
                        break;
                    }
                    locker = self.condition.wait(locker).unwrap();
                }
                if locker.should_exit {
                    return;
                }
                input = locker.input.clone().unwrap();
                seek_id = locker.seek_id;
                // A wake from the input while it is peeked clears this, and then it is peeked again.
                locker.waiting_for_upstream_data = true;
            }

            let mut status = PipelineStatus::Pending;
            let mut checkpoint: PipelineCheckpoint = 0;
            input.peek(&mut |output| {
                status = output.status;
                checkpoint = output.checkpoint;
                if status == PipelineStatus::HaveData {
                    block.copy_from(output.block.unwrap());
                }
            });
            if status == PipelineStatus::HaveData {
                input.consume();
            }

            let mut locker = self.lock();
            let data = &mut *locker;
            if data.seek_id != seek_id {
                continue;
            }
            if status == PipelineStatus::HaveData {
                if !Self::output_has_got_past_while_locked(data, &block) {
                    data.blocks.swap_in_back(&mut block);
                }
                data.waiting_for_upstream_data = false;
            } else if status == PipelineStatus::Suspended {
                // The input dropped what it was decoding, and only a seek gets it going again.
                Self::clear_queue_while_locked(data);
                data.input_is_suspended = true;
            }
            if status == PipelineStatus::EndOfStream {
                data.end_of_input_checkpoint = Some(checkpoint);
                continue;
            }
            data.end_of_input_checkpoint = None;
            self.report_status_while_locked(data, status, checkpoint, seek_id);
        }
    }

    fn fill_output_buffer(&self, buffer: &mut [f32], buffer_starts_playing_at: MonotonicTime) -> usize {
        let mut locker = self.lock();
        let data = &mut *locker;

        let samples_written = 'fill: {
            let now = MonotonicTime::now();
            let time_state = data.time_reader.time_state(now);
            if !data.sample_specification.is_valid() || !time_state.is_advancing {
                data.next_frame_to_play = None;
                break 'fill 0;
            }

            let sample_rate = data.sample_specification.sample_rate();
            let channel_count = usize::from(data.sample_specification.channel_count());
            // The clock advances in real time, so it is wherever it will be when this buffer is heard.
            let due_frame = (time_state.time + (buffer_starts_playing_at - now)).to_time_units(1, sample_rate);
            let drift = data.next_frame_to_play.unwrap_or(due_frame).saturating_sub(due_frame);
            if data.next_frame_to_play.is_none()
                || drift.saturating_abs() > MAXIMUM_NUDGED_DRIFT.to_time_units(1, sample_rate)
            {
                data.next_frame_to_play = Some(due_frame);
            } else if drift > DRIFT_TOLERANCE.to_time_units(1, sample_rate) {
                data.next_frame_to_play = Some(data.next_frame_to_play.unwrap().saturating_sub(1));
            } else if drift < DRIFT_TOLERANCE.to_time_units(1, sample_rate).saturating_neg() {
                data.next_frame_to_play = Some(data.next_frame_to_play.unwrap().saturating_add(1));
            }

            let next_frame = data.next_frame_to_play.as_mut().unwrap();
            let frame_count = buffer.len().checked_div(channel_count).unwrap();
            let mut frames_written: usize = 0;
            while frames_written < frame_count {
                let output_start = frames_written.wrapping_mul(channel_count);
                let output_length = frame_count.wrapping_sub(frames_written).wrapping_mul(channel_count);
                let output = &mut buffer[output_start..output_start.wrapping_add(output_length)];
                let Some(block) = data.blocks.front() else {
                    output.fill(0.0);
                    *next_frame = next_frame.saturating_add(frame_count.wrapping_sub(frames_written) as i64);
                    break;
                };
                if block.end_frame_index() <= *next_frame || *block.sample_specification() != data.sample_specification
                {
                    data.blocks.advance_front();
                    continue;
                }

                if *next_frame < block.first_frame_index() {
                    let silent_frames = (block.first_frame_index().saturating_sub(*next_frame) as usize)
                        .min(frame_count.wrapping_sub(frames_written));
                    output[..silent_frames.wrapping_mul(channel_count)].fill(0.0);
                    frames_written = frames_written.wrapping_add(silent_frames);
                    *next_frame = next_frame.saturating_add(silent_frames as i64);
                    continue;
                }

                let offset_in_block = next_frame.saturating_sub(block.first_frame_index()) as usize;
                let copied_frames = block
                    .copy_to_interleaved(output, offset_in_block)
                    .checked_div(channel_count)
                    .unwrap();
                frames_written = frames_written.wrapping_add(copied_frames);
                *next_frame = next_frame.saturating_add(copied_frames as i64);
                data.written_audio_end = Some(Duration::from_time_units(*next_frame, 1, sample_rate));
                // A block that has all been written is let go of, so that the queue is empty once the last of it is.
                if *next_frame >= block.end_frame_index() {
                    data.blocks.advance_front();
                }
            }
            frame_count.wrapping_mul(channel_count)
        };

        self.signal_while_locked();
        samples_written
    }
}

struct MainThreadData {
    started_creating_playback_stream: bool,
    playing: bool,
    stream_is_playing: bool,
    volume: f64,
}

// Plays audio on a clock that it doesn't drive. Each buffer of the output is given the audio that the clock says is due
// when the buffer is heard: audio that hasn't arrived by then is silence, and audio whose time has passed is skipped.
pub struct LiveAudioSink {
    weak_self: Weak<LiveAudioSink>,

    on_state_changed: Mutex<Option<PipelineStateChangeHandler>>,
    on_audio_output_error: HandlerSlot<AudioOutputErrorHandler>,
    output_factory: Arc<AudioOutputFactory>,
    output_thread_data: Arc<OutputThreadData>,
    time_reader: Mutex<MediaTimeReader>,

    main_thread_data: Mutex<MainThreadData>,
}

impl LiveAudioSink {
    // How far ahead of being heard the output asks for its audio. This is lower than other playback's, so that more of
    // a live playback's delay is left for media that arrives late.
    pub const OUTPUT_LATENCY: Duration = Duration::from_milliseconds(50);

    pub fn try_create(
        main_thread_event_loop: EventLoopHandle,
        time_reader: MediaTimeReader,
        on_state_changed: Option<PipelineStateChangeHandler>,
        output_factory: Arc<AudioOutputFactory>,
    ) -> ErrorOr<Arc<LiveAudioSink>> {
        let sink = Arc::new_cyclic(|weak_sink: &Weak<LiveAudioSink>| {
            let output_thread_data = Arc::new(OutputThreadData::new(
                weak_sink.clone(),
                main_thread_event_loop,
                time_reader.clone(),
            ));
            LiveAudioSink::new(
                weak_sink.clone(),
                output_thread_data,
                time_reader,
                on_state_changed,
                output_factory,
            )
        });

        let output_thread_data = sink.output_thread_data.clone();
        std::thread::Builder::new()
            .name("Live Audio".into())
            .spawn(move || output_thread_data.run())?;
        Ok(sink)
    }

    fn new(
        weak_self: Weak<LiveAudioSink>,
        output_thread_data: Arc<OutputThreadData>,
        time_reader: MediaTimeReader,
        on_state_changed: Option<PipelineStateChangeHandler>,
        output_factory: Arc<AudioOutputFactory>,
    ) -> Self {
        Self {
            weak_self,
            on_state_changed: Mutex::new(on_state_changed),
            on_audio_output_error: HandlerSlot::new(),
            output_factory,
            output_thread_data,
            time_reader: Mutex::new(time_reader),
            main_thread_data: Mutex::new(MainThreadData {
                started_creating_playback_stream: false,
                playing: false,
                stream_is_playing: false,
                volume: 1.0,
            }),
        }
    }

    fn main_thread_data(&self) -> MutexGuard<'_, MainThreadData> {
        self.main_thread_data.lock().unwrap()
    }

    fn dispatch_audio_output_error(&self, error: Error) {
        self.on_audio_output_error.call(|handler| handler(error));
    }

    fn update_playback_stream_state(&self) {
        let stream = self.output_thread_data.lock().playback_stream.clone();
        let Some(stream) = stream else {
            return;
        };
        let playing;
        {
            let mut main_thread_data = self.main_thread_data();
            if main_thread_data.playing == main_thread_data.stream_is_playing {
                return;
            }
            main_thread_data.stream_is_playing = main_thread_data.playing;
            playing = main_thread_data.playing;
        }
        if playing {
            stream.resume(Box::new(|result| {
                if let Err(error) = result {
                    ak::warnln!("LiveAudioSink: Unable to resume the playback stream: {error}");
                }
            }));
            return;
        }
        stream.discard_buffer_and_suspend(Box::new(|result| {
            if let Err(error) = result {
                ak::warnln!("LiveAudioSink: Unable to suspend the playback stream: {error}");
            }
        }));
    }
}

impl Drop for LiveAudioSink {
    fn drop(&mut self) {
        let input;
        // The stream's data callback keeps the output thread data alive, so the two would keep each other going.
        let playback_stream;
        {
            let mut locker = self.output_thread_data.lock();
            input = locker.input.take();
            playback_stream = locker.playback_stream.take();
            locker.should_exit = true;
            self.output_thread_data.signal_while_locked();
        }
        if let Some(input) = &input {
            input.set_wake_handler(None);
        }
        drop(playback_stream);
    }
}

impl MediaPipelineNode for LiveAudioSink {}

impl AudioSink for LiveAudioSink {
    fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()> {
        let weak_output_thread_data = Arc::downgrade(&self.output_thread_data);
        input.set_wake_handler(Some(Box::new(move || {
            let Some(output_thread_data) = weak_output_thread_data.upgrade() else {
                return;
            };
            let mut locker = output_thread_data.lock();
            locker.waiting_for_upstream_data = false;
            output_thread_data.signal_while_locked();
        })));
        {
            let mut locker = self.output_thread_data.lock();
            assert!(locker.input.is_none());
            locker.input = Some(input.clone());
        }
        let sample_specification = self.output_thread_data.lock().sample_specification;
        if sample_specification.is_valid() {
            if let Err(error) = input.set_output_sample_specification(sample_specification) {
                self.disconnect_input(input);
                return Err(error);
            }
            self.reseek_input();
            input.start();
        }
        Ok(())
    }

    fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            assert!(
                data.input
                    .as_ref()
                    .is_some_and(|connected_input| same_object(connected_input, input))
            );
            data.input = None;
            OutputThreadData::clear_queue_while_locked(data);
            // What the input is giving now, or will report, is no longer wanted, and the next input is seeked first.
            data.seek_id = 0;
            data.input_seek_in_flight = false;
            data.waiting_for_upstream_data = false;
            data.input_is_suspended = false;
            data.end_of_input_checkpoint = None;
            data.written_audio_end = None;
        }
        input.set_wake_handler(None);
    }

    fn seek(&self, timestamp: Duration) {
        let input;
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            if !data.sample_specification.is_valid() {
                return;
            }
            input = data.input.clone();
            data.last_seek_id = data.last_seek_id.wrapping_add(1);
            data.seek_id = data.last_seek_id;
            OutputThreadData::clear_queue_while_locked(data);
            data.next_frame_to_play = None;
            data.waiting_for_upstream_data = false;
            data.input_is_suspended = false;
            data.end_of_input_checkpoint = None;
            data.written_audio_end = None;
            data.input_seek_in_flight = input.is_some();
            data.last_reported_status = PipelineStatus::Pending;
        }
        let Some(input) = input else {
            return;
        };
        input.seek(timestamp);

        let mut locker = self.output_thread_data.lock();
        locker.input_seek_in_flight = false;
        self.output_thread_data.signal_while_locked();
    }
}

impl AudioOutputSink for LiveAudioSink {
    fn start(&self) {
        {
            let mut main_thread_data = self.main_thread_data();
            if main_thread_data.started_creating_playback_stream {
                return;
            }
            main_thread_data.started_creating_playback_stream = true;
        }

        let output_thread_data = self.output_thread_data.clone();
        let data_callback = Box::new(
            move |buffer: &mut [f32], buffer_starts_playing_at: MonotonicTime| -> usize {
                output_thread_data.fill_output_buffer(buffer, buffer_starts_playing_at)
            },
        );
        let sink = self.weak_self.upgrade().unwrap();
        self.output_factory.open_output(
            OutputState::Suspended,
            u32::try_from(Self::OUTPUT_LATENCY.to_milliseconds()).unwrap(),
            data_callback,
            Box::new(move |result| {
                let stream = match result {
                    Ok(stream) => stream,
                    Err(error) => {
                        sink.main_thread_data().started_creating_playback_stream = false;
                        sink.dispatch_audio_output_error(error);
                        return;
                    }
                };
                let sample_specification = stream.sample_specification();
                let input = sink.output_thread_data.lock().input.clone();
                if let Some(input) = &input
                    && let Err(error) = input.set_output_sample_specification(sample_specification)
                {
                    sink.main_thread_data().started_creating_playback_stream = false;
                    sink.dispatch_audio_output_error(error);
                    return;
                }
                {
                    let mut locker = sink.output_thread_data.lock();
                    locker.sample_specification = sample_specification;
                    locker.playback_stream = Some(stream.clone());
                }
                let weak_self = Arc::downgrade(&sink);
                stream.set_on_output_lost(Some(Box::new(move || {
                    let Some(sink) = weak_self.upgrade() else {
                        return;
                    };
                    let lost_playback_stream;
                    {
                        let mut locker = sink.output_thread_data.lock();
                        lost_playback_stream = locker.playback_stream.take();
                    }
                    drop(lost_playback_stream);
                    {
                        let mut main_thread_data = sink.main_thread_data();
                        main_thread_data.stream_is_playing = false;
                        main_thread_data.started_creating_playback_stream = false;
                    }
                    sink.start();
                })));
                let volume = sink.main_thread_data().volume;
                sink.set_volume(volume);

                if let Some(input) = input {
                    sink.reseek_input();
                    input.start();
                }
                sink.update_playback_stream_state();
            }),
        );
    }

    fn set_volume(&self, volume: f64) {
        self.main_thread_data().volume = volume;
        let stream = self.output_thread_data.lock().playback_stream.clone();
        if let Some(stream) = stream {
            stream.set_volume(volume, Box::new(|_| {}));
        }
    }

    fn reseek_input(&self) {
        let current_time = self.time_reader.lock().unwrap().current_time();
        self.seek(current_time);
    }

    fn clock_paused(&self) {
        self.main_thread_data().playing = false;
        self.update_playback_stream_state();
        // The audio that the output was given is discarded, so none of it is waited for, and the output takes its place
        // from the clock again.
        let mut locker = self.output_thread_data.lock();
        locker.written_audio_end = None;
        locker.next_frame_to_play = None;
        self.output_thread_data.signal_while_locked();
    }

    fn clock_resumed(&self) {
        self.main_thread_data().playing = true;
        let input_is_suspended;
        {
            let locker = self.output_thread_data.lock();
            input_is_suspended = locker.input_is_suspended;
        }
        if input_is_suspended {
            self.reseek_input();
        }
        self.update_playback_stream_state();
    }

    fn clock_seeked(&self, time: Duration) {
        self.seek(time);
    }

    fn debug_info(&self) -> AudioOutputDebugInfo {
        let locker = self.output_thread_data.lock();
        let Some(stream) = &locker.playback_stream else {
            return AudioOutputDebugInfo::default();
        };
        AudioOutputDebugInfo {
            stream_name: Some(stream.name()),
            stream_sample_specification: Some(stream.sample_specification()),
            disabled_reason: None,
        }
    }

    fn set_on_audio_output_error(&self, handler: Option<AudioOutputErrorHandler>) {
        self.on_audio_output_error.set(handler);
    }
}

#[cfg(test)]
mod tests;

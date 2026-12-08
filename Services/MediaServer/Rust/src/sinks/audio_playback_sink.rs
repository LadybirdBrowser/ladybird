/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::sinks::audio_output_factory::AudioOutputFactory;
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::playback_stream::{OutputState, PlaybackStream};
use libaudio_rust::sample_specification::SampleSpecification;
use libcore_rust::event_loop_handle::{EventLoopHandle, Timer};
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_block_timing_ring::AudioBlockTimingRing;
use libmedia_rust::media_clock::MediaClock;
use libmedia_rust::media_pipeline_node::MediaPipelineNode;
use libmedia_rust::media_time::{MediaTimeProgression, MediaTimeReader, MediaTimeWriter};
use libmedia_rust::pipeline_status::{
    PipelineCheckpoint, PipelineStateChangeHandler, PipelineStatus, is_waiting_for_data, status_change_should_wake,
};
use libmedia_rust::playback_debug_info::AudioOutputDebugInfo;
use libmedia_rust::producers::audio_producer::AudioProducer;
use libmedia_rust::same_object::same_object;
use libmedia_rust::sinks::audio_output_sink::{AudioOutputErrorHandler, AudioOutputSink};
use libmedia_rust::sinks::audio_sink::AudioSink;
use libmedia_rust::synchronized_wake_handler::HandlerSlot;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

const PLAYBACK_MANAGER_DEBUG: bool = false;

const OUTPUT_BLOCK_QUEUE_CAPACITY: usize = 4;

fn audio_processor_will_enqueue(status: PipelineStatus) -> bool {
    if status == PipelineStatus::EndOfStream {
        return true;
    }
    !is_waiting_for_data(status)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamState {
    Suspended,
    // Playback is wanted, but the stream is still stopping for a seek or has yet to open. The clock holds meanwhile.
    Resuming,
    Playing,
}

struct LockedOutputThreadData {
    playback_stream: Option<Arc<dyn PlaybackStream>>,
    sample_specification: SampleSpecification,
    input: Option<Arc<dyn AudioProducer>>,

    blocks: [Box<AudioBlock>; OUTPUT_BLOCK_QUEUE_CAPACITY],
    block_head: usize,
    block_tail: usize,
    block_count: usize,
    next_frame_to_play: i64,
    time_writer: MediaTimeWriter,
    playback_rate: f32,
    // Only changed on the main thread.
    stream_state: StreamState,
    eos_media_frame_remainder: f32,

    last_pull_status: PipelineStatus,
    last_pull_checkpoint: PipelineCheckpoint,
    last_dispatched_status: PipelineStatus,
    last_dispatched_checkpoint: PipelineCheckpoint,
    last_real_data_end_in_frames: i64,

    // While the input is seeking, it still reports its state from before the seek.
    input_seek_in_flight: bool,
    waiting_for_upstream_data: bool,
    resume_from_suspension_requested: bool,
    played_out_check_requested: bool,
    output_thread_signal_count: u64,
}

impl LockedOutputThreadData {
    fn block_timings(&mut self) -> &AudioBlockTimingRing {
        self.time_writer.timing_ring()
    }
}

struct OutputThreadData {
    sink: Weak<AudioPlaybackSink>,
    main_thread_event_loop: EventLoopHandle,

    output_mutex: Mutex<LockedOutputThreadData>,
    output_condition: Condvar,

    seek_id: AtomicU32,
    audio_processor_should_exit: AtomicBool,
}

impl OutputThreadData {
    fn new(
        sink: Weak<AudioPlaybackSink>,
        main_thread_event_loop: EventLoopHandle,
        time_writer: MediaTimeWriter,
    ) -> Self {
        Self {
            sink,
            main_thread_event_loop,
            output_mutex: Mutex::new(LockedOutputThreadData {
                playback_stream: None,
                sample_specification: SampleSpecification::default(),
                input: None,
                blocks: std::array::from_fn(|_| Box::default()),
                block_head: 0,
                block_tail: 0,
                block_count: 0,
                next_frame_to_play: 0,
                time_writer,
                playback_rate: 1.0,
                stream_state: StreamState::Suspended,
                eos_media_frame_remainder: 0.0,
                last_pull_status: PipelineStatus::Pending,
                last_pull_checkpoint: 0,
                last_dispatched_status: PipelineStatus::Pending,
                last_dispatched_checkpoint: 0,
                last_real_data_end_in_frames: 0,
                input_seek_in_flight: false,
                waiting_for_upstream_data: false,
                resume_from_suspension_requested: false,
                played_out_check_requested: false,
                output_thread_signal_count: 0,
            }),
            output_condition: Condvar::new(),
            seek_id: AtomicU32::new(0),
            audio_processor_should_exit: AtomicBool::new(false),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LockedOutputThreadData> {
        self.output_mutex.lock().unwrap()
    }

    fn run_audio_processor(self: &Arc<Self>) {
        let output_thread_data = self;
        let mut output_block = Box::<AudioBlock>::default();
        while !output_thread_data.audio_processor_should_exit.load(Ordering::Relaxed) {
            let mut input: Option<Arc<dyn AudioProducer>>;
            let signal_count_at_start;
            {
                let locker = output_thread_data.lock();
                input = locker.input.clone();
                signal_count_at_start = locker.output_thread_signal_count;
            }

            if let Some(input) = &input {
                let seek_id_at_probe;
                let input_seek_in_flight;
                {
                    let locker = output_thread_data.lock();
                    seek_id_at_probe = output_thread_data.seek_id.load(Ordering::SeqCst);
                    input_seek_in_flight = locker.input_seek_in_flight;
                }
                if !input_seek_in_flight {
                    let mut status = PipelineStatus::Pending;
                    let mut checkpoint: PipelineCheckpoint = 0;
                    input.peek(&mut |probe| {
                        status = probe.status;
                        checkpoint = probe.checkpoint;
                    });
                    let mut locker = output_thread_data.lock();
                    let data = &mut *locker;
                    if output_thread_data.seek_id.load(Ordering::SeqCst) == seek_id_at_probe {
                        if status == PipelineStatus::Suspended {
                            output_thread_data.handle_input_suspension_while_locked(data, seek_id_at_probe);
                        } else {
                            if audio_processor_will_enqueue(status) {
                                data.last_pull_status = status;
                                data.last_pull_checkpoint = checkpoint;
                                data.waiting_for_upstream_data = false;
                            }
                            // Nothing is pulled while the playback rate is zero, so the status is reported here.
                            if data.playback_rate == 0.0 && seek_id_at_probe != 0 {
                                data.last_pull_status = status;
                                data.last_pull_checkpoint = checkpoint;
                                output_thread_data.report_input_status_while_locked(
                                    data,
                                    status,
                                    checkpoint,
                                    seek_id_at_probe,
                                );
                            }
                        }
                    }
                }
            }

            let seek_id_at_pull;
            {
                let mut locker = output_thread_data.lock();
                if output_thread_data.audio_processor_should_exit.load(Ordering::Relaxed) {
                    break;
                }
                // A signal sent since this iteration began may have changed what the probe saw, and it will not be
                // sent again, so the input must be probed again rather than waited on.
                if locker.output_thread_signal_count != signal_count_at_start {
                    continue;
                }
                if output_thread_data.seek_id.load(Ordering::SeqCst) == 0 {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if locker.input.is_none() {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if locker.input_seek_in_flight {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if locker.block_count == OUTPUT_BLOCK_QUEUE_CAPACITY {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if locker.waiting_for_upstream_data {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if locker.playback_rate == 0.0 {
                    drop(output_thread_data.output_condition.wait(locker).unwrap());
                    continue;
                }
                if output_thread_data.audio_processor_should_exit.load(Ordering::Relaxed) {
                    continue;
                }
                locker.waiting_for_upstream_data = true;
                seek_id_at_pull = output_thread_data.seek_id.load(Ordering::SeqCst);
                input = locker.input.clone();
            }
            let input = input.unwrap();

            let mut status = PipelineStatus::Pending;
            let mut checkpoint: PipelineCheckpoint = 0;
            input.peek(&mut |output| {
                status = output.status;
                checkpoint = output.checkpoint;
                if status == PipelineStatus::HaveData {
                    output_block.copy_from(output.block.unwrap());
                }
            });
            if status == PipelineStatus::HaveData {
                input.consume();
            } else {
                output_block.clear();
            }

            {
                let mut locker = output_thread_data.lock();
                let data = &mut *locker;
                if output_thread_data.seek_id.load(Ordering::SeqCst) != seek_id_at_pull {
                    continue;
                }
                if status == PipelineStatus::Suspended {
                    output_thread_data.handle_input_suspension_while_locked(data, seek_id_at_pull);
                    continue;
                }
                data.last_pull_status = status;
                data.last_pull_checkpoint = checkpoint;
                if status == PipelineStatus::HaveData && output_block.end_frame_index() <= data.next_frame_to_play {
                    data.waiting_for_upstream_data = false;
                    continue;
                }
                if status == PipelineStatus::EndOfStream {
                    assert!(output_block.is_empty());
                    assert!(data.sample_specification.is_valid());
                    let channel_count = data.sample_specification.channel_count();
                    let frame_count = 1024usize.checked_div(usize::from(channel_count)).unwrap();
                    assert!(frame_count > 0);
                    let maybe_previous_timing = data.block_timings().latest_timing();
                    let mut first_frame_index = data.last_real_data_end_in_frames.max(data.next_frame_to_play);
                    if let Some(previous_timing) = &maybe_previous_timing {
                        first_frame_index = first_frame_index.max(previous_timing.end_frame_index());
                    }
                    output_block.initialize_at_frame_index(data.sample_specification, first_frame_index, frame_count);
                    for channel in 0..usize::from(output_block.channel_count()) {
                        output_block.channel_data_mut(channel).fill(0.0);
                    }

                    let sample_rate = data.sample_specification.sample_rate();
                    let media_frame_count_with_remainder =
                        (frame_count as f32 * data.playback_rate) + data.eos_media_frame_remainder;
                    let media_frame_count = media_frame_count_with_remainder as i64;
                    data.eos_media_frame_remainder = media_frame_count_with_remainder - media_frame_count as f32;
                    let mut media_time_start = Duration::from_time_units(first_frame_index, 1, sample_rate);
                    if let Some(previous_timing) = &maybe_previous_timing {
                        media_time_start = previous_timing.media_time_at_frame_index(first_frame_index);
                    }
                    output_block.set_media_time_start(media_time_start);
                    output_block.set_media_time_duration(Duration::from_time_units(media_frame_count, 1, sample_rate));
                }
                if !output_block.is_empty() {
                    assert!(audio_processor_will_enqueue(status));
                    let enqueued_block_timing = *output_block.timing();
                    std::mem::swap(&mut data.blocks[data.block_tail], &mut output_block);
                    data.block_tail = data.block_tail.wrapping_add(1) % OUTPUT_BLOCK_QUEUE_CAPACITY;
                    data.block_count = data.block_count.wrapping_add(1);
                    data.block_timings().enqueue(enqueued_block_timing);

                    if let Some(playback_stream) = &data.playback_stream {
                        playback_stream.notify_data_available();
                    }

                    if status == PipelineStatus::HaveData {
                        data.last_real_data_end_in_frames = enqueued_block_timing.end_frame_index();
                        data.eos_media_frame_remainder = 0.0;
                    }
                }

                if audio_processor_will_enqueue(status) {
                    data.waiting_for_upstream_data = false;
                }

                output_thread_data.report_input_status_while_locked(data, status, checkpoint, seek_id_at_pull);
            }
        }
    }

    fn move_output_to_playback_stream_buffer(
        &self,
        buffer: &mut [f32],
        buffer_starts_playing_at: MonotonicTime,
    ) -> usize {
        assert!(!buffer.is_empty());

        let mut locker = self.lock();
        let data = &mut *locker;

        let first_frame_to_play = data.next_frame_to_play;
        let mut samples_written: usize = 0;
        while samples_written < buffer.len() && data.block_count > 0 {
            let head_block = &data.blocks[data.block_head];
            let channel_count = usize::from(head_block.channel_count());
            let block_start_frame = head_block.first_frame_index();
            let block_end_frame = block_start_frame.saturating_add(head_block.frame_count() as i64);

            if data.next_frame_to_play >= block_end_frame {
                data.block_head = data.block_head.wrapping_add(1) % OUTPUT_BLOCK_QUEUE_CAPACITY;
                data.block_count = data.block_count.wrapping_sub(1);
                continue;
            }

            if data.next_frame_to_play < block_start_frame {
                let silence_samples =
                    (block_start_frame.saturating_sub(data.next_frame_to_play) as usize).wrapping_mul(channel_count);
                let samples_to_silence = silence_samples.min(buffer.len().wrapping_sub(samples_written));
                for i in 0..samples_to_silence {
                    buffer[samples_written.wrapping_add(i)] = 0.0;
                }
                samples_written = samples_written.wrapping_add(samples_to_silence);
                data.next_frame_to_play = data
                    .next_frame_to_play
                    .saturating_add(samples_to_silence.checked_div(channel_count).unwrap() as i64);
                continue;
            }

            let offset_in_head_frames = data.next_frame_to_play.saturating_sub(block_start_frame) as usize;
            let samples_to_copy = head_block.copy_to_interleaved(&mut buffer[samples_written..], offset_in_head_frames);

            samples_written = samples_written.wrapping_add(samples_to_copy);
            data.next_frame_to_play = data
                .next_frame_to_play
                .saturating_add(samples_to_copy.checked_div(channel_count).unwrap() as i64);

            if offset_in_head_frames
                .wrapping_mul(channel_count)
                .wrapping_add(samples_to_copy)
                == head_block.sample_count()
            {
                data.block_head = data.block_head.wrapping_add(1) % OUTPUT_BLOCK_QUEUE_CAPACITY;
                data.block_count = data.block_count.wrapping_sub(1);
            }
        }

        if samples_written > 0 {
            data.time_writer.refresh_audio_anchor(
                buffer_starts_playing_at,
                first_frame_to_play,
                data.sample_specification.sample_rate(),
                MediaTimeProgression::Advancing,
            );
        }

        self.request_played_out_check_if_needed_while_locked(data);

        self.signal_output_thread_while_locked(data);
        samples_written
    }

    fn hold_clock_at_played_frame_while_locked(
        &self,
        data: &mut LockedOutputThreadData,
        time_reader: &MediaTimeReader,
    ) -> i64 {
        let now = MonotonicTime::now();
        let played_frame = time_reader
            .output_frame_index(now)
            .unwrap_or(data.next_frame_to_play)
            .min(data.next_frame_to_play);
        let mut progression = MediaTimeProgression::Resuming;
        if data.stream_state == StreamState::Suspended {
            progression = MediaTimeProgression::Stopped;
        }
        data.time_writer
            .refresh_audio_anchor(now, played_frame, data.sample_specification.sample_rate(), progression);
        played_frame
    }

    fn handle_input_suspension_while_locked(self: &Arc<Self>, data: &mut LockedOutputThreadData, seek_id: u32) {
        data.block_head = 0;
        data.block_tail = 0;
        data.block_count = 0;
        data.last_real_data_end_in_frames = data.next_frame_to_play;
        data.waiting_for_upstream_data = true;

        data.last_pull_status = PipelineStatus::Suspended;
        let (status, checkpoint) = (data.last_pull_status, data.last_pull_checkpoint);
        self.dispatch_state_if_changed(data, status, checkpoint, seek_id);
        self.request_resume_from_suspension_while_locked(data);
    }

    fn request_resume_from_suspension_while_locked(&self, data: &mut LockedOutputThreadData) {
        if data.resume_from_suspension_requested {
            return;
        }
        data.resume_from_suspension_requested = true;
        let sink = self.sink.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            if let Some(strong_sink) = sink.upgrade() {
                strong_sink.resume_input_from_suspension();
            }
        });
    }

    fn request_played_out_check_if_needed_while_locked(&self, data: &mut LockedOutputThreadData) {
        if !is_waiting_for_data(data.last_pull_status) {
            return;
        }
        if data.last_pull_status == data.last_dispatched_status
            && data.last_pull_checkpoint == data.last_dispatched_checkpoint
        {
            return;
        }
        if data.next_frame_to_play < data.last_real_data_end_in_frames {
            return;
        }
        if data.played_out_check_requested {
            return;
        }
        data.played_out_check_requested = true;
        let sink = self.sink.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            if let Some(strong_sink) = sink.upgrade() {
                strong_sink.dispatch_waiting_status_once_played_out();
            }
        });
    }

    fn signal_output_thread_while_locked(&self, data: &mut LockedOutputThreadData) {
        data.output_thread_signal_count = data.output_thread_signal_count.wrapping_add(1);
        self.output_condition.notify_all();
    }

    fn report_input_status_while_locked(
        self: &Arc<Self>,
        data: &mut LockedOutputThreadData,
        status: PipelineStatus,
        checkpoint: PipelineCheckpoint,
        seek_id: u32,
    ) {
        if is_waiting_for_data(status) {
            // The output may run dry due to the input running slightly behind our playback rate, so we need to start
            // the timer here as well to ensure that it triggers even if the PlaybackStream goes idle due to underrun.
            self.request_played_out_check_if_needed_while_locked(data);
            return;
        }
        if !status_change_should_wake(data.last_dispatched_status, status) {
            return;
        }
        self.dispatch_state_if_changed(data, status, checkpoint, seek_id);
    }

    fn dispatch_state_if_changed(
        self: &Arc<Self>,
        data: &mut LockedOutputThreadData,
        status: PipelineStatus,
        checkpoint: PipelineCheckpoint,
        seek_id: u32,
    ) {
        if status == data.last_dispatched_status && checkpoint == data.last_dispatched_checkpoint {
            return;
        }
        data.last_dispatched_status = status;
        data.last_dispatched_checkpoint = checkpoint;
        let output_thread_data = self.clone();
        self.main_thread_event_loop.deferred_invoke(move || {
            if output_thread_data.seek_id.load(Ordering::SeqCst) != seek_id {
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
}

struct MainThreadData {
    started_creating_playback_stream: bool,
    playing: bool,
    volume: f64,

    seek_target_awaiting_discard: Option<Duration>,
}

pub struct AudioPlaybackSink {
    weak_self: Weak<AudioPlaybackSink>,

    main_thread_event_loop: EventLoopHandle,
    on_state_changed: Mutex<Option<PipelineStateChangeHandler>>,
    on_audio_output_error: HandlerSlot<AudioOutputErrorHandler>,
    output_factory: Arc<AudioOutputFactory>,

    main_thread_data: Mutex<MainThreadData>,

    output_thread_data: Arc<OutputThreadData>,
    played_out_timer: Timer,
    time_reader: Mutex<MediaTimeReader>,
}

impl AudioPlaybackSink {
    pub fn try_create(
        main_thread_event_loop: EventLoopHandle,
        on_state_changed: Option<PipelineStateChangeHandler>,
        output_factory: Arc<AudioOutputFactory>,
    ) -> ErrorOr<Arc<AudioPlaybackSink>> {
        let time_writer = MediaTimeWriter::create()?;
        let time_reader = MediaTimeReader::create(time_writer.duplicate_buffer()?)?;
        let sink = Arc::new_cyclic(|weak_sink: &Weak<AudioPlaybackSink>| {
            let output_thread_data = Arc::new(OutputThreadData::new(
                weak_sink.clone(),
                main_thread_event_loop.clone(),
                time_writer,
            ));
            AudioPlaybackSink::new(
                weak_sink.clone(),
                main_thread_event_loop,
                output_thread_data,
                time_reader,
                on_state_changed,
                output_factory,
            )
        });

        let output_thread_data = sink.output_thread_data.clone();
        std::thread::Builder::new()
            .name("Audio Processor".into())
            .spawn(move || output_thread_data.run_audio_processor())?;

        Ok(sink)
    }

    fn new(
        weak_self: Weak<AudioPlaybackSink>,
        main_thread_event_loop: EventLoopHandle,
        output_thread_data: Arc<OutputThreadData>,
        time_reader: MediaTimeReader,
        on_state_changed: Option<PipelineStateChangeHandler>,
        output_factory: Arc<AudioOutputFactory>,
    ) -> Self {
        let weak_sink = weak_self.clone();
        let played_out_timer = Timer::create_single_shot(
            main_thread_event_loop.clone(),
            Duration::from_milliseconds(0),
            move || {
                if let Some(sink) = weak_sink.upgrade() {
                    sink.dispatch_waiting_status_once_played_out();
                }
            },
        );
        Self {
            weak_self,
            main_thread_event_loop,
            on_state_changed: Mutex::new(on_state_changed),
            on_audio_output_error: HandlerSlot::new(),
            output_factory,
            main_thread_data: Mutex::new(MainThreadData {
                started_creating_playback_stream: false,
                playing: false,
                volume: 1.0,
                seek_target_awaiting_discard: None,
            }),
            output_thread_data,
            played_out_timer,
            time_reader: Mutex::new(time_reader),
        }
    }

    fn main_thread_data(&self) -> MutexGuard<'_, MainThreadData> {
        self.main_thread_data.lock().unwrap()
    }

    fn current_time(&self) -> Duration {
        self.time_reader.lock().unwrap().current_time()
    }

    fn seek_target_awaiting_discard(&self) -> Option<Duration> {
        self.main_thread_data().seek_target_awaiting_discard
    }

    fn dispatch_audio_output_error(&self, error: Error) {
        self.on_audio_output_error.call(|handler| handler(error));
    }

    // A stream may complete a request on any thread. The sink is let go of on the main thread.
    fn release_on_main_thread(sink: Arc<AudioPlaybackSink>, stream: Arc<dyn PlaybackStream>) {
        let main_thread_event_loop = sink.main_thread_event_loop.clone();
        main_thread_event_loop.deferred_invoke(move || {
            drop(stream);
            drop(sink);
        });
    }

    fn create_playback_stream(&self) {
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
                output_thread_data.move_output_to_playback_stream_buffer(buffer, buffer_starts_playing_at)
            },
        );
        let target_latency_ms: u32 = 100;

        let sink = self.weak_self.upgrade().unwrap();
        self.output_factory.open_output(
            OutputState::Suspended,
            target_latency_ms,
            data_callback,
            Box::new(move |result| {
                let stream = match result {
                    Ok(stream) => stream,
                    Err(error) => {
                        sink.dispatch_audio_output_error(error);
                        return;
                    }
                };
                let sample_specification = stream.sample_specification();
                sink.output_thread_data.lock().sample_specification = sample_specification;
                let input = sink.output_thread_data.lock().input.clone();
                if let Some(input) = &input
                    && let Err(error) = input.set_output_sample_specification(sample_specification)
                {
                    sink.dispatch_audio_output_error(error);
                    return;
                }
                {
                    let mut locker = sink.output_thread_data.lock();
                    locker.playback_stream = Some(stream.clone());
                }
                let weak_self = Arc::downgrade(&sink);
                stream.set_on_output_lost(Some(Box::new(move || {
                    if let Some(sink) = weak_self.upgrade() {
                        sink.reopen_playback_stream_after_loss();
                    }
                })));
                let volume = sink.main_thread_data().volume;
                sink.set_volume(volume);

                let seek_target_awaiting_discard = sink.main_thread_data().seek_target_awaiting_discard.take();
                if let Some(seek_target_awaiting_discard) = seek_target_awaiting_discard {
                    sink.seek(seek_target_awaiting_discard);
                    if let Some(input) = &input {
                        input.start();
                    }
                    return;
                }

                if let Some(input) = &input {
                    input.seek(sink.current_time());
                    input.start();
                }

                {
                    let mut locker = sink.output_thread_data.lock();
                    sink.output_thread_data.seek_id.fetch_add(1, Ordering::SeqCst);
                    sink.output_thread_data.signal_output_thread_while_locked(&mut locker);
                }

                sink.update_playback_stream_state();
            }),
        );
    }

    fn dispatch_waiting_status_once_played_out(&self) {
        let output_thread_data = &self.output_thread_data;
        let mut locker = output_thread_data.lock();
        let data = &mut *locker;
        if data.playback_stream.is_none() || !data.sample_specification.is_valid() {
            return;
        }
        if self.seek_target_awaiting_discard().is_some() {
            return;
        }

        if !data.played_out_check_requested {
            return;
        }
        let status = data.last_pull_status;
        if !is_waiting_for_data(status) || data.next_frame_to_play < data.last_real_data_end_in_frames {
            data.played_out_check_requested = false;
            return;
        }

        // Until a buffer has anchored the clock, nothing has been written that could still be playing.
        let played_frame_index = self
            .time_reader
            .lock()
            .unwrap()
            .output_frame_index(MonotonicTime::now())
            .unwrap_or(data.next_frame_to_play);
        let frames_until_played_out = data.last_real_data_end_in_frames.saturating_sub(played_frame_index);
        if frames_until_played_out > 0 {
            // The played position only advances while the stream is playing, and resuming the stream checks again.
            // Timers are imprecise, so this may fire early, in which case it waits for the remainder.
            if data.stream_state == StreamState::Playing {
                let delay =
                    Duration::from_time_units(frames_until_played_out, 1, data.sample_specification.sample_rate());
                self.played_out_timer.start_with_interval(delay);
            }
            return;
        }

        data.played_out_check_requested = false;
        let checkpoint = data.last_pull_checkpoint;
        let seek_id = output_thread_data.seek_id.load(Ordering::SeqCst);
        output_thread_data.dispatch_state_if_changed(data, status, checkpoint, seek_id);
    }

    fn resume_input_from_suspension(&self) {
        {
            let mut locker = self.output_thread_data.lock();
            locker.resume_from_suspension_requested = false;
            if locker.last_pull_status != PipelineStatus::Suspended {
                return;
            }
        }
        if !self.main_thread_data().playing {
            return;
        }

        // Seeking realigns our output frame indices with the media time that the reseeked chain will produce.
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "AudioPlaybackSink({:p}): Resuming the suspended input",
                std::ptr::from_ref(self)
            );
        }
        self.seek(self.current_time());
    }

    fn playback_is_wanted_while_locked(&self, data: &LockedOutputThreadData) -> bool {
        self.main_thread_data().playing && data.playback_rate != 0.0
    }

    fn playback_is_wanted(&self) -> bool {
        self.playback_is_wanted_while_locked(&self.output_thread_data.lock())
    }

    fn set_stream_state(&self, state: StreamState) {
        let mut locker = self.output_thread_data.lock();
        locker.stream_state = state;
    }

    fn update_playback_stream_state(&self) {
        if !self.playback_is_wanted() {
            self.pause_playback_stream();
            return;
        }
        if self.seek_target_awaiting_discard().is_some() || self.output_thread_data.lock().playback_stream.is_none() {
            self.hold_clock_until_stream_can_resume();
            return;
        }
        self.resume_playback_stream();
    }

    fn hold_clock_until_stream_can_resume(&self) {
        let mut locker = self.output_thread_data.lock();
        let data = &mut *locker;
        if data.stream_state == StreamState::Resuming {
            return;
        }
        // Only a seek stops a playing stream for playback that is still wanted, and it changes the state itself.
        assert!(data.stream_state == StreamState::Suspended);
        data.stream_state = StreamState::Resuming;
        if data.sample_specification.is_valid() {
            let _ = self
                .output_thread_data
                .hold_clock_at_played_frame_while_locked(data, &self.time_reader.lock().unwrap());
        }
    }

    fn reopen_playback_stream_after_loss(&self) {
        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "AudioPlaybackSink({:p}): The audio output is gone; opening a new one",
                std::ptr::from_ref(self)
            );
        }
        let lost_playback_stream;
        {
            let mut locker = self.output_thread_data.lock();
            lost_playback_stream = locker.playback_stream.take();
            locker.stream_state = StreamState::Suspended;
        }
        drop(lost_playback_stream);
        self.main_thread_data().started_creating_playback_stream = false;
        // With no stream this only records the target; the new stream seeks there once it opens, and plays on if we
        // were.
        self.seek(self.current_time());
        self.create_playback_stream();
    }

    fn playback_stream_is_current(&self, stream: &Arc<dyn PlaybackStream>) -> bool {
        let locker = self.output_thread_data.lock();
        locker
            .playback_stream
            .as_ref()
            .is_some_and(|playback_stream| same_object(playback_stream, stream))
    }

    fn resume_playback_stream(&self) {
        let stream;
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            if data.stream_state == StreamState::Playing {
                return;
            }
            let Some(playback_stream) = &data.playback_stream else {
                return;
            };
            stream = playback_stream.clone();

            if PLAYBACK_MANAGER_DEBUG {
                ak::dbgln!(
                    "AudioPlaybackSink({:p}): Resuming the playback stream",
                    std::ptr::from_ref(self)
                );
            }
            data.stream_state = StreamState::Playing;
            data.time_writer.refresh_audio_anchor(
                MonotonicTime::now(),
                data.next_frame_to_play,
                data.sample_specification.sample_rate(),
                MediaTimeProgression::Resuming,
            );
        }
        let sink = self.weak_self.upgrade().unwrap();
        let resumed_stream = stream.clone();
        stream.resume(Box::new(move |result| {
            let stream = resumed_stream;
            if let Err(error) = result {
                ak::warnln!("Unexpected error while resuming AudioPlaybackSink: {error}");
                AudioPlaybackSink::release_on_main_thread(sink, stream);
                return;
            }
            let main_thread_event_loop = sink.main_thread_event_loop.clone();
            main_thread_event_loop.deferred_invoke(move || {
                if !sink.playback_stream_is_current(&stream) {
                    return;
                }
                if PLAYBACK_MANAGER_DEBUG {
                    ak::dbgln!("AudioPlaybackSink({:p}): Playback stream resumed", Arc::as_ptr(&sink));
                }
                sink.dispatch_waiting_status_once_played_out();
            });
        }));
    }

    fn pause_playback_stream(&self) {
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            if data.stream_state == StreamState::Suspended {
                return;
            }

            // A stream that is not playing is already stopped or stopping, so only the clock changes from holding to
            // stopped.
            if data.stream_state == StreamState::Resuming {
                data.stream_state = StreamState::Suspended;
                if data.sample_specification.is_valid() {
                    let _ = self
                        .output_thread_data
                        .hold_clock_at_played_frame_while_locked(data, &self.time_reader.lock().unwrap());
                }
                return;
            }
            if data.playback_stream.is_none() {
                return;
            }
        }

        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "AudioPlaybackSink({:p}): Discarding and suspending the playback stream",
                std::ptr::from_ref(self)
            );
        }
        self.set_stream_state(StreamState::Suspended);
        let stream = self.output_thread_data.lock().playback_stream.clone().unwrap();
        let sink = self.weak_self.upgrade().unwrap();
        let discarded_stream = stream.clone();
        stream.discard_buffer_and_suspend(Box::new(move |result| {
            let stream = discarded_stream;
            if let Err(error) = result {
                ak::warnln!("Unexpected error while pausing AudioPlaybackSink: {error}");
                AudioPlaybackSink::release_on_main_thread(sink, stream);
                return;
            }
            // The frames the stream still held were never heard, so the clock stops where the device got to and the
            // input is read again from there.
            let played_frame;
            {
                let mut locker = sink.output_thread_data.lock();
                let data = &mut *locker;
                let stream_is_current = data
                    .playback_stream
                    .as_ref()
                    .is_some_and(|playback_stream| same_object(playback_stream, &stream));
                if !stream_is_current {
                    drop(locker);
                    AudioPlaybackSink::release_on_main_thread(sink, stream);
                    return;
                }
                played_frame = sink
                    .output_thread_data
                    .hold_clock_at_played_frame_while_locked(data, &sink.time_reader.lock().unwrap());
            }
            let main_thread_event_loop = sink.main_thread_event_loop.clone();
            main_thread_event_loop.deferred_invoke(move || {
                if !sink.playback_stream_is_current(&stream) || sink.seek_target_awaiting_discard().is_some() {
                    return;
                }
                sink.reseek_input_continuing_at_output_frame(Some(played_frame));
            });
        }));
    }

    pub fn reseek_input_continuing_at_output_frame(&self, continue_at_output_frame: Option<i64>) {
        let input;
        let mut timestamp;
        let output_frame;
        self.played_out_timer.stop();
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            // Without a playback stream, the input will be seeked once the stream is created.
            if data.input.is_none() || data.playback_stream.is_none() {
                return;
            }
            input = data.input.clone().unwrap();

            output_frame = continue_at_output_frame.unwrap_or(data.next_frame_to_play);
            data.next_frame_to_play = output_frame;
            timestamp = Duration::from_time_units(output_frame, 1, data.sample_specification.sample_rate());
            if let Some(timing) = data.block_timings().find_timing_for_frame_index(output_frame) {
                timestamp = timing.media_time_at_frame_index(output_frame);
            }

            self.output_thread_data.seek_id.fetch_add(1, Ordering::SeqCst);
            data.block_head = 0;
            data.block_tail = 0;
            data.block_count = 0;
            data.last_real_data_end_in_frames = output_frame;
            data.eos_media_frame_remainder = 0.0;
            data.last_pull_status = PipelineStatus::Pending;
            data.last_dispatched_status = PipelineStatus::Pending;
            data.played_out_check_requested = false;
            data.waiting_for_upstream_data = true;
            data.input_seek_in_flight = true;
            self.output_thread_data.signal_output_thread_while_locked(data);
        }

        input.seek_continuing_at_output_frame(timestamp, output_frame);

        let mut locker = self.output_thread_data.lock();
        locker.input_seek_in_flight = false;
        self.output_thread_data.signal_output_thread_while_locked(&mut locker);
    }
}

impl Drop for AudioPlaybackSink {
    fn drop(&mut self) {
        let input;
        // The stream's data callback keeps the output thread data alive, so the two would keep each other going.
        let playback_stream;
        {
            let mut locker = self.output_thread_data.lock();
            input = locker.input.take();
            playback_stream = locker.playback_stream.take();
            self.output_thread_data
                .audio_processor_should_exit
                .store(true, Ordering::Relaxed);
            self.output_thread_data.signal_output_thread_while_locked(&mut locker);
        }
        if let Some(input) = &input {
            input.set_wake_handler(None);
        }
        drop(playback_stream);
    }
}

impl MediaPipelineNode for AudioPlaybackSink {}

impl AudioSink for AudioPlaybackSink {
    fn connect_input(&self, input: &Arc<dyn AudioProducer>) -> ErrorOr<()> {
        let weak_output_thread_data = Arc::downgrade(&self.output_thread_data);
        input.set_wake_handler(Some(Box::new(move || {
            // Pure relay: never peek here (that would race the output thread). Just wake it to pull.
            let Some(output_thread_data) = weak_output_thread_data.upgrade() else {
                return;
            };
            let mut locker = output_thread_data.lock();
            locker.waiting_for_upstream_data = false;
            output_thread_data.signal_output_thread_while_locked(&mut locker);
        })));
        let sample_specification = self.output_thread_data.lock().sample_specification;
        if sample_specification.is_valid() {
            if let Err(error) = input.set_output_sample_specification(sample_specification) {
                input.set_wake_handler(None);
                return Err(error);
            }
            let playback_rate = self.output_thread_data.lock().playback_rate;
            if playback_rate != 0.0 {
                input.set_playback_rate(playback_rate);
            }
            input.seek(self.current_time());
            input.start();
        }
        let mut locker = self.output_thread_data.lock();
        assert!(locker.input.is_none());
        locker.input = Some(input.clone());
        self.output_thread_data.signal_output_thread_while_locked(&mut locker);
        Ok(())
    }

    fn disconnect_input(&self, input: &Arc<dyn AudioProducer>) {
        {
            let mut locker = self.output_thread_data.lock();
            assert!(
                locker
                    .input
                    .as_ref()
                    .is_some_and(|connected_input| same_object(connected_input, input))
            );
            locker.input = None;
        }
        input.set_wake_handler(None);
    }

    fn seek(&self, time: Duration) {
        AudioPlaybackSink::seek(self, time);
    }
}

impl AudioPlaybackSink {
    pub fn seek(&self, time: Duration) {
        let already_discarding_for_seek;
        {
            let mut main_thread_data = self.main_thread_data();
            already_discarding_for_seek = main_thread_data.seek_target_awaiting_discard.is_some();
            main_thread_data.seek_target_awaiting_discard = Some(time);
        }

        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            if data.playback_stream.is_none() {
                data.stream_state = StreamState::Suspended;
                if self.playback_is_wanted_while_locked(data) {
                    data.stream_state = StreamState::Resuming;
                }
                data.time_writer.seek(time);
                if data.sample_specification.is_valid() && data.stream_state == StreamState::Resuming {
                    data.time_writer.refresh_audio_anchor(
                        MonotonicTime::now(),
                        time.to_time_units(1, data.sample_specification.sample_rate()),
                        data.sample_specification.sample_rate(),
                        MediaTimeProgression::Resuming,
                    );
                }
                return;
            }
        }

        let seek_target_in_frames =
            time.to_time_units(1, self.output_thread_data.lock().sample_specification.sample_rate());
        self.played_out_timer.stop();
        {
            let mut locker = self.output_thread_data.lock();
            let data = &mut *locker;
            self.output_thread_data.seek_id.fetch_add(1, Ordering::SeqCst);

            data.next_frame_to_play = seek_target_in_frames;

            data.last_pull_status = PipelineStatus::Pending;
            data.last_dispatched_status = PipelineStatus::Pending;
            data.last_real_data_end_in_frames = seek_target_in_frames;
            data.played_out_check_requested = false;
            data.eos_media_frame_remainder = 0.0;

            // Discard the stale output ring; upstream no longer signals the move in-band.
            data.block_head = 0;
            data.block_tail = 0;
            data.block_count = 0;
            data.block_timings().clear();

            data.waiting_for_upstream_data = true;
            data.input_seek_in_flight = data.input.is_some();
            data.stream_state = StreamState::Suspended;
            if self.playback_is_wanted_while_locked(data) {
                data.stream_state = StreamState::Resuming;
            }
            data.time_writer.seek(time);
            if data.stream_state == StreamState::Resuming {
                data.time_writer.refresh_audio_anchor(
                    MonotonicTime::now(),
                    seek_target_in_frames,
                    data.sample_specification.sample_rate(),
                    MediaTimeProgression::Resuming,
                );
            }
        }

        let input = self.output_thread_data.lock().input.clone();
        if let Some(input) = &input {
            input.seek(time);

            let mut locker = self.output_thread_data.lock();
            locker.input_seek_in_flight = false;
            self.output_thread_data.signal_output_thread_while_locked(&mut locker);
        }

        if already_discarding_for_seek {
            return;
        }

        if PLAYBACK_MANAGER_DEBUG {
            ak::dbgln!(
                "AudioPlaybackSink({:p}): Discarding the playback stream's buffer for a seek to {}",
                std::ptr::from_ref(self),
                time
            );
        }
        let stream = self.output_thread_data.lock().playback_stream.clone().unwrap();
        let sink = self.weak_self.upgrade().unwrap();
        let discarded_stream = stream.clone();
        stream.discard_buffer_and_suspend(Box::new(move |result| {
            let stream = discarded_stream;
            if let Err(error) = result {
                ak::warnln!("Unexpected error while seeking AudioPlaybackSink: {error}");
                AudioPlaybackSink::release_on_main_thread(sink, stream);
                return;
            }
            let main_thread_event_loop = sink.main_thread_event_loop.clone();
            main_thread_event_loop.deferred_invoke(move || {
                // The target waits for the stream that replaced this one, which seeks there as it opens.
                if !sink.playback_stream_is_current(&stream) {
                    return;
                }
                if PLAYBACK_MANAGER_DEBUG {
                    ak::dbgln!(
                        "AudioPlaybackSink({:p}): Playback stream stopped for the seek",
                        Arc::as_ptr(&sink)
                    );
                }
                sink.main_thread_data().seek_target_awaiting_discard = None;
                sink.update_playback_stream_state();
                sink.dispatch_waiting_status_once_played_out();
            });
        }));
    }
}

impl AudioOutputSink for AudioPlaybackSink {
    fn start(&self) {
        self.create_playback_stream();
    }

    fn set_volume(&self, volume: f64) {
        self.main_thread_data().volume = volume;

        let playback_stream = self.output_thread_data.lock().playback_stream.clone();
        if let Some(playback_stream) = playback_stream {
            playback_stream.set_volume(
                volume,
                Box::new(|_| {
                    // FIXME: Do we even need this function to return a promise?
                }),
            );
        }
    }

    // The clock is this sink's own, so it stays where it is.
    fn reseek_input(&self) {
        // A seek whose stream is still stopping has yet to read its data, so it can simply read the new data instead.
        if let Some(seek_target_awaiting_discard) = self.seek_target_awaiting_discard() {
            self.seek(seek_target_awaiting_discard);
            return;
        }

        // Continue from what was already written to the stream, so that neither a gap nor a repeat can be heard.
        self.reseek_input_continuing_at_output_frame(None);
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

impl MediaClock for AudioPlaybackSink {
    fn time_reader(&self) -> MediaTimeReader {
        self.time_reader.lock().unwrap().clone()
    }

    fn resume(&self) {
        self.main_thread_data().playing = true;
        self.resume_input_from_suspension();
        self.update_playback_stream_state();
    }

    fn pause(&self) {
        self.main_thread_data().playing = false;
        self.update_playback_stream_state();
    }

    fn seek(&self, time: Duration) {
        AudioPlaybackSink::seek(self, time);
    }

    fn set_playback_rate(&self, rate: f32) {
        assert!(rate >= 0.0);
        let input;
        {
            let mut locker = self.output_thread_data.lock();
            input = locker.input.clone();
            locker.playback_rate = rate;
            self.output_thread_data.signal_output_thread_while_locked(&mut locker);
        }

        if let Some(input) = &input
            && rate != 0.0
        {
            input.set_playback_rate(rate);
        }

        self.update_playback_stream_state();
    }
}

#[cfg(test)]
mod tests;

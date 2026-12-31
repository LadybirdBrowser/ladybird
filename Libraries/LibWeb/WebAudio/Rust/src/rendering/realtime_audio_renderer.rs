/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::needless_range_loop, clippy::manual_memcpy)]
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::{Arc, Mutex};

use ak::time::MonotonicTime;
use libaudio_rust::output_session::OutputSession;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libaudio_rust::playback_stream::{self, OutputState, PlaybackStream, PlaybackStreamRequestCompletion};

use super::audio_bus::AudioBus;
use super::render_graph::RenderGraph;
use super::render_node::RenderContext;
use crate::control_message_queue::ControlMessageQueue;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{EventLoopHandle, ThreadBound};

const TARGET_LATENCY_MS: u32 = 100;

fn ignore_completion() -> PlaybackStreamRequestCompletion {
    Box::new(|_| {})
}

pub trait RealtimeAudioRendererClient {
    fn sources_ended(&self, nodes: &[u64]);
}

// The output buffer most recently handed to the stream, and when its first frame plays.
#[derive(Default)]
struct OutputAnchor {
    version: AtomicU64,
    first_frame_index: AtomicU64,
    end_frame_index: AtomicU64,
    plays_at_nanoseconds: AtomicI64,
}

impl OutputAnchor {
    fn store(&self, first_frame_index: u64, end_frame_index: u64, plays_at_nanoseconds: i64) {
        let version = self.version.load(Ordering::Relaxed);
        self.version.store(version.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::SeqCst);
        self.first_frame_index.store(first_frame_index, Ordering::Relaxed);
        self.end_frame_index.store(end_frame_index, Ordering::Relaxed);
        self.plays_at_nanoseconds.store(plays_at_nanoseconds, Ordering::Relaxed);
        self.version.store(version.wrapping_add(2), Ordering::Release);
    }

    fn read(&self) -> Option<(u64, u64, i64)> {
        for _retry in 0..32 {
            let version_before = self.version.load(Ordering::Acquire);
            if !version_before.is_multiple_of(2) {
                continue;
            }
            let copy = (
                self.first_frame_index.load(Ordering::Relaxed),
                self.end_frame_index.load(Ordering::Relaxed),
                self.plays_at_nanoseconds.load(Ordering::Relaxed),
            );
            fence(Ordering::Acquire);
            let version_after = self.version.load(Ordering::Relaxed);
            if version_before == version_after {
                return Some(copy);
            }
        }
        None
    }
}

// The control thread reconfigures it for each stream it opens, possibly while an older stream's callback still runs.
struct RenderState {
    // Counts the streams opened. A callback renders only while its stream is the latest.
    output_generation: u64,
    graph: RenderGraph,
    device_bus: Option<Box<AudioBus>>,
    device_channel_count: usize,
    frames_output: u64,
    playhead_step: f64,
    playhead: f64,
    pending_samples: Vec<f32>,
}

// Renders an AudioContext's graph in real time, pulled by the audio output device: the playback stream's data request
// callback runs on the platform's audio thread and renders just enough render quanta to fill the device's buffer.
// Progress is reported back to the control thread by posting events to the main thread's event loop.
// https://webaudio.github.io/web-audio-api/#AudioContext
pub struct RealtimeAudioRenderer {
    control_message_queue: Arc<ControlMessageQueue>,
    destination_node_id: u64,
    sample_rate: f32,
    quantum_size: usize,
    output_session: Arc<OutputSession>,
    playback_stream: Mutex<Option<Arc<dyn PlaybackStream>>>,
    control_thread: EventLoopHandle,
    client: ThreadBound<RefCell<Option<Rc<dyn RealtimeAudioRendererClient>>>>,
    frames_rendered: AtomicU64,
    suspended: AtomicBool,
    shutting_down: AtomicBool,
    output_anchor: OutputAnchor,
    device_sample_rate: AtomicU32,
    state: Mutex<RenderState>,
}

impl RealtimeAudioRenderer {
    pub fn new(
        queue: Arc<ControlMessageQueue>,
        destination_node_id: u64,
        sample_rate: f32,
        quantum_size: usize,
        playback_group: PlaybackGroupId,
    ) -> Arc<Self> {
        Arc::new(Self {
            control_message_queue: queue,
            destination_node_id,
            sample_rate,
            quantum_size,
            output_session: OutputSession::create(CoreEventLoop::current(), playback_group),
            playback_stream: Mutex::new(None),
            control_thread: CoreEventLoop::current(),
            client: ThreadBound::new(RefCell::new(None)),
            frames_rendered: AtomicU64::new(0),
            suspended: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            output_anchor: OutputAnchor::default(),
            device_sample_rate: AtomicU32::new(0),
            state: Mutex::new(RenderState {
                output_generation: 0,
                graph: RenderGraph::default(),
                device_bus: None,
                device_channel_count: 0,
                frames_output: 0,
                playhead_step: 1.,
                playhead: 0.,
                pending_samples: Vec::new(),
            }),
        })
    }

    /// The callback is set on the control thread before rendering starts and is always invoked on the control thread. It
    /// is cleared when the context is suspended, closes, or its document becomes inactive.
    pub fn set_client(&self, client: Option<Rc<dyn RealtimeAudioRendererClient>>) {
        self.client.get().replace(client);
    }

    pub fn start_rendering(self: &Arc<Self>) {
        assert!(self.playback_stream.lock().unwrap().is_none());
        let output_generation = {
            let mut state = self.state.lock().unwrap();
            state.graph.set_destination(self.destination_node_id);
            state.output_generation += 1;
            state.output_generation
        };

        // The stream is created in a suspended state so the device configuration can be recorded before the first data
        // request callback runs on the audio thread.
        let filling_renderer = Arc::clone(self);
        let opening_renderer = Arc::clone(self);
        playback_stream::create(
            OutputState::Suspended,
            TARGET_LATENCY_MS,
            Arc::clone(&self.output_session),
            Box::new(move |buffer, buffer_starts_playing_at| {
                filling_renderer.fill_output_buffer(output_generation, buffer, buffer_starts_playing_at.nanoseconds())
            }),
            Box::new(move |stream| {
                let Ok(stream) = stream else {
                    return;
                };
                let lost_renderer = Arc::clone(&opening_renderer);
                stream.set_on_output_lost(Some(Box::new(move || lost_renderer.output_lost())));
                let specification = stream.sample_specification();
                opening_renderer.set_playback_stream(
                    stream,
                    usize::from(specification.channel_count()),
                    specification.sample_rate(),
                );
            }),
        );
    }

    fn set_playback_stream(self: &Arc<Self>, stream: Arc<dyn PlaybackStream>, channel_count: usize, sample_rate: u32) {
        if self.shutting_down.load(Ordering::SeqCst) {
            stream.discard_buffer_and_suspend(ignore_completion());
            return;
        }
        let device_bus = Some(Box::new(AudioBus::new(channel_count, self.quantum_size)));
        let replaced_device_bus = {
            let mut state = self.state.lock().unwrap();
            if state.device_channel_count != channel_count {
                state.pending_samples.clear();
                state.playhead = 0.;
            }
            state.device_channel_count = channel_count;
            self.device_sample_rate.store(sample_rate, Ordering::Relaxed);

            // When the device sample rate differs from the context's, the rendered audio is resampled by advancing
            // through the rendered frames at this rate.
            state.playhead_step = f64::from(self.sample_rate) / f64::from(sample_rate);
            std::mem::replace(&mut state.device_bus, device_bus)
        };
        drop(replaced_device_bus);
        *self.playback_stream.lock().unwrap() = Some(Arc::clone(&stream));
        if !self.suspended.load(Ordering::SeqCst) {
            stream.resume(ignore_completion());
        }
    }

    fn playback_stream(&self) -> Option<Arc<dyn PlaybackStream>> {
        self.playback_stream.lock().unwrap().clone()
    }

    // The device went away with the process behind it: a new stream picks the graph up where it stands.
    fn output_lost(self: &Arc<Self>) {
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        *self.playback_stream.lock().unwrap() = None;
        self.start_rendering();
    }

    pub fn resume(&self) {
        self.suspended.store(false, Ordering::SeqCst);
        if let Some(stream) = self.playback_stream() {
            stream.resume(ignore_completion());
        }
    }

    pub fn suspend(&self) {
        self.suspended.store(true, Ordering::SeqCst);
        if let Some(stream) = self.playback_stream() {
            stream.drain_buffer_and_suspend(ignore_completion());
        }
    }

    pub fn stop(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        let stream = self.playback_stream.lock().unwrap().take();
        if let Some(stream) = stream {
            stream.discard_buffer_and_suspend(ignore_completion());
        }
    }

    pub fn frames_rendered(&self) -> u64 {
        self.frames_rendered.load(Ordering::SeqCst)
    }

    /// The amount of audio the output device has played so far, in seconds.
    pub fn output_time_played(&self) -> f64 {
        let now_nanoseconds = MonotonicTime::now().nanoseconds();
        let maybe_anchor = self.output_anchor.read();
        let device_sample_rate = self.device_sample_rate.load(Ordering::Relaxed);
        if maybe_anchor.is_none() || device_sample_rate == 0 {
            return 0.;
        }
        let (first_frame_index, end_frame_index, plays_at_nanoseconds) = maybe_anchor.unwrap();
        let seconds_since_buffer_started = (now_nanoseconds - plays_at_nanoseconds).max(0) as f64 / 1e9;
        let buffer_start_seconds = first_frame_index as f64 / f64::from(device_sample_rate);
        let buffer_end_seconds = end_frame_index as f64 / f64::from(device_sample_rate);
        if buffer_end_seconds < buffer_start_seconds + seconds_since_buffer_started {
            buffer_end_seconds
        } else {
            buffer_start_seconds + seconds_since_buffer_started
        }
    }

    fn fill_output_buffer(
        self: &Arc<Self>,
        output_generation: u64,
        buffer: &mut [f32],
        buffer_starts_playing_at: i64,
    ) -> usize {
        let mut state = self.state.lock().unwrap();
        let state = &mut *state;
        if state.output_generation != output_generation
            || self.shutting_down.load(Ordering::SeqCst)
            || state.device_channel_count == 0
        {
            return 0;
        }
        let channel_count = state.device_channel_count;
        let frames_requested = buffer.len() / channel_count;
        self.output_anchor.store(
            state.frames_output,
            state.frames_output + frames_requested as u64,
            buffer_starts_playing_at,
        );
        state.frames_output += frames_requested as u64;
        for frame in 0..frames_requested {
            let first_frame = state.playhead as usize;
            let fraction = (state.playhead - first_frame as f64) as f32;

            // Interpolation between adjacent rendered frames requires one frame of lookahead.
            while state.pending_samples.len() / channel_count < first_frame + 2 {
                self.render_quantum_into_pending_samples(state);
            }
            for channel in 0..channel_count {
                let mut sample = state.pending_samples[first_frame * channel_count + channel];
                if fraction != 0. {
                    let next_sample = state.pending_samples[(first_frame + 1) * channel_count + channel];
                    sample += fraction * (next_sample - sample);
                }
                buffer[frame * channel_count + channel] = sample;
            }
            state.playhead += state.playhead_step;
        }

        // Trim rendered frames preceding the playhead. If resampling advances the playhead beyond the rendered frames,
        // carry the remaining offset into the next callback.
        let rendered_frames = state.pending_samples.len() / channel_count;
        let consumed_frames = (state.playhead as usize).min(rendered_frames);
        if consumed_frames > 0 {
            state.pending_samples.drain(..consumed_frames * channel_count);
            state.playhead -= consumed_frames as f64;
        }
        buffer.len()
    }

    fn render_quantum_into_pending_samples(self: &Arc<Self>, state: &mut RenderState) {
        state.graph.apply_control_messages(self.control_message_queue.drain());
        let context = RenderContext {
            sample_rate: f64::from(self.sample_rate),
            quantum_size: self.quantum_size,
            quantum_start_frame: self.frames_rendered.load(Ordering::SeqCst),
            may_wait_for_control_thread: false,
        };
        state.graph.render_quantum(&context);

        // Mix the destination's output to the stream's channel layout and append it as interleaved samples.
        if let Some(device_bus) = &mut state.device_bus {
            device_bus.zero();
            if let Some(destination_node) = state.graph.destination() {
                device_bus.sum_from(unsafe { &*destination_node.data().output(0) }, true);
            }
            let sample_offset = state.pending_samples.len();
            state
                .pending_samples
                .resize(sample_offset + self.quantum_size * state.device_channel_count, 0.);
            for frame in 0..self.quantum_size {
                for channel in 0..state.device_channel_count {
                    state.pending_samples[sample_offset + frame * state.device_channel_count + channel] =
                        device_bus.channel(channel)[frame];
                }
            }
        }
        self.frames_rendered
            .fetch_add(self.quantum_size as u64, Ordering::SeqCst);
        let ended_nodes = state.graph.take_ended_nodes();
        if !ended_nodes.is_empty() {
            let renderer = Arc::clone(self);
            self.control_thread.deferred_invoke(move || {
                let client = renderer.client.get().borrow().clone();
                if let Some(client) = client {
                    client.sources_ended(&ended_nodes);
                }
            });
        }
    }
}

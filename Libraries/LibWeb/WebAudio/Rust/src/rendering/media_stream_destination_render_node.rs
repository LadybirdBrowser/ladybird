/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::needless_range_loop)]
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{EventLoopHandle, ThreadBound};

use super::audio_bus::AudioBus;
use super::audio_frame_ring::AudioFrameRing;
use super::render_graph::RenderGraph;
use super::render_node::*;
use super::render_nodes::{NodeProcessor, node_handle};

pub trait MediaStreamDestinationClient {
    /// The ring has audio to take out.
    fn drain(&self, ring: &AudioFrameRing);
}

/// Carries the audio of a MediaStreamAudioDestinationNode from the rendering thread to the control thread.
pub struct MediaStreamDestinationPipe {
    ring: AudioFrameRing,

    // Set by the rendering thread when it schedules a drain on the control thread and cleared
    // by the control thread when the drain runs, coalescing the notifications down to one
    // wakeup per rendered burst.
    drain_pending: AtomicBool,
    control_thread: EventLoopHandle,
    client: ThreadBound<RefCell<Option<Rc<dyn MediaStreamDestinationClient>>>>,
}

impl MediaStreamDestinationPipe {
    pub fn new(channel_count: usize) -> Arc<Self> {
        // The renderer produces audio in bursts of up to ~100 ms (its device buffer target), and
        // the control thread drains on a deferred-invoke cadence after each burst; 8192 frames
        // (~170 ms at 48 kHz) absorb a full burst plus scheduling jitter.
        const RING_CAPACITY_IN_FRAMES: usize = 8192;
        Arc::new(Self {
            ring: AudioFrameRing::new(RING_CAPACITY_IN_FRAMES, channel_count),
            drain_pending: AtomicBool::new(false),
            control_thread: CoreEventLoop::current(),
            client: ThreadBound::new(RefCell::new(None)),
        })
    }

    /// Control thread only.
    pub fn set_client(&self, client: Option<Rc<dyn MediaStreamDestinationClient>>) {
        self.client.get().replace(client);
    }

    // Coalesced render→control notification, following the renderer's ended-sources pattern:
    // at most one queued drain per rendered burst, so the control thread wakes up ~10 times
    // per second rather than once per quantum.
    fn request_drain(self: &Arc<Self>) {
        if self.drain_pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let pipe = Arc::clone(self);
        self.control_thread.deferred_invoke(move || {
            pipe.drain_pending.store(false, Ordering::Release);
            let client = pipe.client.get().borrow().clone();
            if let Some(client) = client {
                client.drain(&pipe.ring);
            }
        });
    }
}

// https://webaudio.github.io/web-audio-api/#MediaStreamAudioDestinationNode
struct MediaStreamDestinationRenderNode {
    pipe: Arc<MediaStreamDestinationPipe>,
    mix_bus: AudioBus,
    interleaved_scratch: Vec<f32>,
}

impl NodeProcessor for MediaStreamDestinationRenderNode {
    unsafe fn process(&mut self, data: &RenderNodeData, graph: &RenderGraph, context: &RenderContext) {
        unsafe {
            let input = &*data.pull_input(graph, context, 0);

            // Mix the input to the track's channel count and interleave it into the shared ring. If
            // the control thread has stalled and the ring is full, the newest frames are dropped; the
            // consumer resynchronizes when it drains.
            self.mix_bus.zero();
            self.mix_bus.sum_from(
                input,
                data.channel_interpretation.get() == ChannelInterpretation::Speakers,
            );
            let channel_count = self.mix_bus.channel_count();
            for frame in 0..context.quantum_size {
                for channel_index in 0..channel_count {
                    self.interleaved_scratch[frame * channel_count + channel_index] =
                        self.mix_bus.channel(channel_index)[frame];
                }
            }
            self.pipe.ring.try_push(&self.interleaved_scratch);

            self.pipe.request_drain();
        }
    }
}

pub fn create_media_stream_destination_render_node(
    node_id: u64,
    quantum_size: usize,
    pipe: Arc<MediaStreamDestinationPipe>,
) -> Box<NodeHandle> {
    let channel_count = pipe.ring.channel_count();
    let data = RenderNodeData::new(node_id, 1, 0, quantum_size, channel_count);

    // NB: The control thread queues SetChannelConfig before AddNode and messages addressed to
    //     unknown nodes are dropped, so the constructor must establish the node's channel
    //     configuration itself.
    // https://webaudio.github.io/web-audio-api/#MediaStreamAudioDestinationNode
    data.channel_count.set(channel_count);
    data.channel_count_mode.set(ChannelCountMode::Explicit);
    data.channel_interpretation.set(ChannelInterpretation::Speakers);
    node_handle(
        data,
        MediaStreamDestinationRenderNode {
            pipe,
            mix_bus: AudioBus::new(channel_count, quantum_size),
            interleaved_scratch: vec![0.; quantum_size * channel_count],
        },
    )
}

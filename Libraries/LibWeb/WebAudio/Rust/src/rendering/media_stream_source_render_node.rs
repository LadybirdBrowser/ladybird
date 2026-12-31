/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::needless_range_loop)]
use std::sync::Arc;

use super::audio_frame_ring::AudioFrameRing;
use super::render_graph::RenderGraph;
use super::render_node::*;
use super::render_nodes::{BusRef, NodeProcessor, node_handle};
use crate::MAX_NUMBER_OF_CHANNELS;

// https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
struct MediaStreamSourceRenderNode {
    ring: Arc<AudioFrameRing>,
    interleaved_scratch: Vec<f32>,
}

impl NodeProcessor for MediaStreamSourceRenderNode {
    unsafe fn process(&mut self, data: &RenderNodeData, _graph: &RenderGraph, context: &RenderContext) {
        unsafe {
            let source_output = BusRef(data.output(0));

            // The number of channels of the output corresponds to the number of channels of the track.
            let channel_count = self.ring.channel_count();
            source_output.set_channel_count(channel_count);
            source_output.zero();

            // Drain the ring sequentially, up to one render quantum. When the producer has not
            // delivered enough frames yet (startup, scheduling jitter), the tail of the quantum stays
            // silent; skipping ahead to "the most recent frames" instead would drift against the
            // producer's cadence and repeat or drop content.
            let frames_to_pop = context.quantum_size.min(self.ring.frames_available());
            if frames_to_pop == 0 {
                return;
            }
            self.interleaved_scratch.resize(frames_to_pop * channel_count, 0.);
            let frames_popped = self.ring.try_pop(&mut self.interleaved_scratch);
            for channel_index in 0..channel_count {
                let output_samples = source_output.channel_mut(channel_index);
                for frame in 0..frames_popped {
                    output_samples[frame] = self.interleaved_scratch[frame * channel_count + channel_index];
                }
            }

            // The producer converts track samples to the context's sample rate before filling the ring.
        }
    }
}

pub fn create_media_stream_source_render_node(
    node_id: u64,
    quantum_size: usize,
    ring: Arc<AudioFrameRing>,
) -> Box<NodeHandle> {
    let mut data = RenderNodeData::new(node_id, 0, 1, quantum_size, 2);
    data.reserve_output_channels(0, MAX_NUMBER_OF_CHANNELS);

    // NB: The control thread queues SetChannelConfig before AddNode and messages addressed to
    //     unknown nodes are dropped, so the constructor must establish the node's channel
    //     configuration itself.
    // https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
    data.channel_count.set(2);
    data.channel_count_mode.set(ChannelCountMode::Max);
    data.channel_interpretation.set(ChannelInterpretation::Speakers);
    node_handle(
        data,
        MediaStreamSourceRenderNode {
            ring,
            interleaved_scratch: Vec::with_capacity(quantum_size * MAX_NUMBER_OF_CHANNELS),
        },
    )
}

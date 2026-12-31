/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16String;
use ak::time::{Duration, MonotonicTime};
use libjs_rust::api::Trace;
use libweb_webaudio::rendering::audio_frame_ring::AudioFrameRing;
use libweb_webaudio::rendering::media_stream_destination_render_node::{
    MediaStreamDestinationClient, MediaStreamDestinationPipe, create_media_stream_destination_render_node,
};

use super::audio_context::AudioContext;
use super::audio_node::{AnyAudioNode, AudioNode, AudioNodeDefaultOptions, AudioNodeOptions, ChannelCountMode};
use super::base_audio_context::{AnyBaseAudioContext, BaseAudioContext};
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_into_abi, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_constraints::MediaTrackSettings;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};

// https://webaudio.github.io/web-audio-api/#MediaStreamAudioDestinationNode
#[derive(Trace)]
#[repr(C)]
pub(crate) struct MediaStreamAudioDestinationNode {
    node: AudioNode,

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiodestinationnode-stream
    stream: Ref<MediaStream>,
    track: Ref<MediaStreamTrack>,
    #[gc(untraced)]
    pipe: OnceCell<Arc<MediaStreamDestinationPipe>>,
}

inherits!(MediaStreamAudioDestinationNode, AudioNode, node);

impl Wrappable for MediaStreamAudioDestinationNode {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.node.cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(node: Ref<Self>) {
        // Drop the feeder of the track — and with it its weak reference to the track — on the
        // control thread. Any drain the render node still has queued becomes a no-op.
        if let Some(pipe) = node.pipe.get() {
            pipe.set_client(None);
        }
        node.node.finalize_node();
    }
}

unsafe extern "C" {
    fn web_media_capture_deliver_audio_frames(
        track: *mut c_void,
        interleaved_samples: ak::Span<'_, f32>,
        channel_count: u8,
        sample_rate: u32,
        captured_at_ns: i64,
    );
}

/// Gives the track the audio that the render node renders.
struct TrackFeeder {
    // The feeder holds the track weakly, as the node keeps the track alive: a root would keep alive all that the
    // track's listeners reach, which can be the node, whose finalizer drops the feeder.
    track: WeakCppCell,
    sample_rate: u32,
    chunk: RefCell<Vec<f32>>,
    next_captured_at: Cell<Option<MonotonicTime>>,
}

impl MediaStreamDestinationClient for TrackFeeder {
    fn drain(&self, ring: &AudioFrameRing) {
        let Some(track) = self.track.get() else {
            return;
        };
        let duration_of = |frame_count: usize| Duration::from_time_units(frame_count as i64, 1, self.sample_rate);

        // The render thread doesn't say when it rendered what is in the ring, and renders ahead in bursts. So the audio
        // is timed on from when it was first drained, by how much of it there has been, and timed anew when it gets
        // further ahead of now than a burst would take it. Rendering ahead never puts the audio behind, so audio that
        // falls behind after a pause in rendering is timed anew soon, before live playback would drop it as late.
        const MAXIMUM_LEAD: Duration = Duration::from_milliseconds(250);
        const MAXIMUM_LAG: Duration = Duration::from_milliseconds(50);
        let now = MonotonicTime::now();
        let rendered_by_now = now - duration_of(ring.frames_available());
        let mut captured_at = self
            .next_captured_at
            .get()
            .filter(|&next| next <= now + MAXIMUM_LEAD && rendered_by_now - next <= MAXIMUM_LAG)
            .unwrap_or(rendered_by_now);

        // Forward the rendered audio to the track in render-quantum-sized chunks — the
        // granularity real-time consumers pace themselves against.
        let channel_count = ring.channel_count();
        let mut chunk = self.chunk.borrow_mut();
        chunk.resize(BaseAudioContext::RENDER_QUANTUM_SIZE as usize * channel_count, 0.);
        loop {
            let frame_count = ring.try_pop(&mut chunk);
            if frame_count == 0 {
                break;
            }
            // SAFETY: The track is a live MediaStreamTrack.
            unsafe {
                web_media_capture_deliver_audio_frames(
                    track.as_ptr(),
                    ak::Span::new(&chunk[..frame_count * channel_count]),
                    channel_count as u8,
                    self.sample_rate,
                    captured_at.nanoseconds(),
                );
            }
            captured_at += duration_of(frame_count);
        }
        self.next_captured_at.set(Some(captured_at));
    }
}

impl MediaStreamAudioDestinationNode {
    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiodestinationnode-mediastreamaudiodestinationnode
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: &AudioNodeOptions,
    ) -> WebIdlResult<Ref<Self>> {
        // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiodestinationnode-stream
        // A MediaStream containing a single MediaStreamTrack with the same number of channels as
        // the node itself, and whose kind attribute has the value "audio".
        // NB: The track is deviceless — it carries no deviceId, so registering audio sinks on it
        //     never opens a capture stream; it is fed exclusively by this node's render node.
        let track = MediaStreamTrack::create(
            cx.vm(),
            MediaStreamTrackKind::Audio,
            Utf16String::from_ascii(b"MediaStreamAudioDestinationNode"),
            false,
        );
        let stream = MediaStream::create(cx.vm());
        stream.add_track_steps(cx.vm(), AnyMediaStreamTrack::MediaStreamTrack(track));

        // 1. Initialize the AudioNode this, with context and options as arguments.
        let node = allocate(cx.vm(), |defer_gc| Self {
            node: AudioNode::new(defer_gc, AnyBaseAudioContext::AudioContext(context), 2),
            stream,
            track,
            pipe: OnceCell::new(),
        });
        node.node.set_this(AnyAudioNode::MediaStreamAudioDestinationNode(node));
        node.node.event_target().set_owner(node);

        // https://webaudio.github.io/web-audio-api/#MediaStreamAudioDestinationNode
        let default_options = AudioNodeDefaultOptions {
            channel_count_mode: ChannelCountMode::Explicit,
            ..Default::default()
        };
        node.node.initialize_audio_node_options(cx, options, &default_options)?;
        let sample_rate = context.sample_rate_value() as u32;
        // Advertise the delivery format in the track's settings so downstream consumers (e.g. a
        // MediaStreamAudioSourceNode built on this track) can size their pipelines for it.
        // FIXME: Changing the node's channelCount after construction should change the track's
        //        channel count as well; the ring's layout is currently fixed at creation.
        track.set_settings(MediaTrackSettings {
            sample_rate: Some(sample_rate),
            channel_count: Some(node.node.channel_count_value()),
            ..Default::default()
        });
        // SAFETY: The track is live.
        let track = unsafe { CppCell::from_raw(cell_into_abi(track)) };
        let pipe = MediaStreamDestinationPipe::new(node.node.channel_count_value() as usize);
        pipe.set_client(Some(Rc::new(TrackFeeder {
            track: WeakCppCell::new(cx.vm(), &track),
            sample_rate,
            chunk: RefCell::new(Vec::new()),
            next_captured_at: Cell::new(None),
        })));
        node.node
            .queue_render_node_creation(create_media_stream_destination_render_node(
                node.node.node_id(),
                BaseAudioContext::RENDER_QUANTUM_SIZE as usize,
                Arc::clone(node.pipe.get_or_init(|| pipe)),
            ));
        Ok(node)
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: AudioNodeOptions,
    ) -> WebIdlResult<Ref<Self>> {
        Self::create(cx, context, &options)
    }

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiodestinationnode-stream
    pub(crate) fn stream(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaStream>> {
        Ok(self.stream)
    }
}

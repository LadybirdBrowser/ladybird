/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use libjs_rust::api::{Trace, Utf16View};
use libweb_webaudio::rendering::audio_frame_ring::AudioFrameRing;
use libweb_webaudio::rendering::media_stream_source_render_node::create_media_stream_source_render_node;

use super::audio_context::AudioContext;
use super::audio_node::{AnyAudioNode, AudioNode, AudioNodeDefaultOptions, AudioNodeOptions};
use super::base_audio_context::{AnyBaseAudioContext, BaseAudioContext};
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};

// https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
#[derive(Trace)]
#[repr(C)]
pub(crate) struct MediaStreamAudioSourceNode {
    node: AudioNode,

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastream
    media_stream: Ref<MediaStream>,

    // [[input track]]: the first audio track of the input stream, ordered by track id.
    input_track: libjs_rust::api::GcRefCell<Option<AnyMediaStreamTrack>>,

    // Carries the track's audio from the producing thread to the ring of the render node. It is registered on the input
    // track, and never references this GC node. None once this is detached, or if the audio can't be converted.
    #[gc(untraced)]
    sink: Cell<Option<NonNull<c_void>>>,
}

inherits!(MediaStreamAudioSourceNode, AudioNode, node);

impl Wrappable for MediaStreamAudioSourceNode {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.node.cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(node: Ref<Self>) {
        node.node.finalize_node();

        // NB: Finalizers run before any dead cell is destroyed, so detaching from the input track
        //     is safe even when the track is collected in the same garbage collection cycle.
        if let Some(track) = &*node.input_track.borrow()
            && let Some(sink) = node.sink.take()
        {
            // SAFETY: The track is live, and the sink is the one that it was given.
            unsafe { web_audio_media_source_detach(track.as_abi(), sink) };
        }
    }
}

pub(crate) struct MediaStreamAudioSourceOptions {
    pub media_stream: Ref<MediaStream>,
}

#[expect(improper_ctypes, reason = "C++ only passes the ring back")]
unsafe extern "C" {
    /// Takes over the reference to the ring, and gives out one to the sink that web_audio_media_source_detach() takes.
    fn web_audio_media_source_attach(
        track: *mut c_void,
        ring: *const AudioFrameRing,
        channel_count: u32,
        sample_rate: f32,
    ) -> Option<NonNull<c_void>>;
    fn web_audio_media_source_detach(track: *mut c_void, sink: NonNull<c_void>);
}

impl MediaStreamAudioSourceNode {
    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastreamaudiosourcenode
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: &MediaStreamAudioSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. If the mediaStream member of options does not reference a MediaStream that has at least one MediaStreamTrack
        //    whose kind attribute has the value "audio", throw an InvalidStateError and abort these steps. Else, let this
        //    stream be inputStream.
        let input_stream = options.media_stream;
        let audio_tracks = input_stream.tracks_of_kind(cx.vm(), Some(MediaStreamTrackKind::Audio));
        if audio_tracks.is_empty() {
            return Err(Exception::dom("InvalidStateError", "MediaStream has no audio tracks"));
        }

        // 2. Let tracks be the list of all MediaStreamTracks of inputStream that have a kind of "audio".
        // 3. Sort the elements in tracks based on their id attribute using an ordering on sequences of code unit values.
        audio_tracks.values_mut().sort_unstable_by(|a, b| {
            Utf16View::of_string(a.id_value())
                .code_units()
                .cmp(Utf16View::of_string(b.id_value()).code_units())
        });

        // 4. Initialize the AudioNode this, with context and options as arguments.
        let node = allocate(cx.vm(), |defer_gc| Self {
            node: AudioNode::new(defer_gc, AnyBaseAudioContext::AudioContext(context), 2),
            media_stream: input_stream,
            input_track: libjs_rust::api::GcRefCell::new(None),
            sink: Cell::new(None),
        });
        node.node.set_this(AnyAudioNode::MediaStreamAudioSourceNode(node));
        node.node.event_target().set_owner(node);

        // https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
        node.node.initialize_audio_node_options(
            cx,
            &AudioNodeOptions::default(),
            &AudioNodeDefaultOptions::default(),
        )?;

        // 5. Set an internal slot [[input track]] on this MediaStreamAudioSourceNode to be the first element of tracks.
        //    This is the track used as the input audio for this MediaStreamAudioSourceNode.
        *node.input_track.borrow_mut(cx.vm()) = audio_tracks.get(0);
        let track = audio_tracks.get(0).expect("there is an audio track");
        let channel_count = if track.channel_count() == Some(1) { 1 } else { 2 };
        const RING_CAPACITY_IN_FRAMES: usize = 3 * 960;
        let ring = Arc::new(AudioFrameRing::new(RING_CAPACITY_IN_FRAMES, channel_count as usize));
        node.node
            .queue_render_node_creation(create_media_stream_source_render_node(
                node.node.node_id(),
                BaseAudioContext::RENDER_QUANTUM_SIZE as usize,
                Arc::clone(&ring),
            ));
        // SAFETY: The track is a live MediaStreamTrack.
        node.sink.set(unsafe {
            web_audio_media_source_attach(
                track.as_abi(),
                Arc::into_raw(ring),
                channel_count,
                context.sample_rate_value(),
            )
        });
        context.add_media_stream_source(cx.vm(), node);
        Ok(node)
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: MediaStreamAudioSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        Self::create(cx, context, &options)
    }

    pub(crate) fn has_live_input_track(&self) -> bool {
        self.input_track.borrow().as_ref().is_some_and(|track| track.is_live())
    }

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastream
    pub(crate) fn media_stream(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaStream>> {
        Ok(self.media_stream)
    }
}

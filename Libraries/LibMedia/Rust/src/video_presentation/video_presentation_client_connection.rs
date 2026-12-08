/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::invalidate_held_data::InvalidateHeldData;
use crate::ipc_types::video_presentation_client::{self, messages as client_messages};
use crate::ipc_types::video_presentation_server::{self, messages as server_messages};
use crate::media_time::MediaTimeReader;
use crate::pipeline_status::{PipelineCheckpoint, PipelineStatus};
use crate::producers::remote_video_producer::{self, RemoteVideoProducer};
use crate::producers::video_producer::VideoProducer;
use crate::sinks::displaying_video_sink::{
    DisplayingVideoSink, DisplayingVideoSinkEffect, DisplayingVideoSinkFrameCounts,
};
use crate::subsampling::Subsampling;
use crate::thread_safe_weakable::{ThreadSafeWeakRef, ThreadSafeWeakable};
use crate::video_frame::VideoFrame;
use crate::video_frame_metadata::frame_plane_layout;
use crate::video_frame_pool::create_received_video_frame;
use crate::video_sink_handle::VideoSinkHandle;
use ak::error::{Error, ErrorOr};
use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::populate_for_reading;
use libcore_rust::event_loop_handle::EventLoopHandle;
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatcherSlot};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

type ClientEndpoint = video_presentation_client::Endpoint;
type ServerEndpoint = video_presentation_server::Endpoint;

pub type VideoPresentationClientDispatcherSlot = DispatcherSlot<ClientEndpoint, ServerEndpoint>;

// What the host is to do about a sink once a call into it has returned, in the order the effects came about in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoPresentationSinkEffect {
    // The sink has a new frame to present, or needs its updates to be driven again.
    PresentNeeded,
    // The sink started or stopped ticking, catching up, or having an up-to-date frame.
    FreshnessChanged,
}

// What the host is to do once a call into the connection has returned, in the order the effects came about in.
pub enum VideoPresentationClientEffect {
    // The edge that create_edge() asked for has its sink.
    SinkReady {
        handle: VideoSinkHandle,
        sink: VideoPresentationSink,
    },
    Sink {
        handle: VideoSinkHandle,
        effect: VideoPresentationSinkEffect,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoPresentationSinkUpdateResult {
    pub new_frame_available: bool,
    pub may_require_updates: bool,
    pub effects: Vec<VideoPresentationSinkEffect>,
}

struct EdgeState {
    handle: VideoSinkHandle,
    // The sink that the host was handed. Only this sink hands the host its effects.
    reported_sink: Option<std::sync::Weak<DisplayingVideoSink>>,
    consumer: Option<Arc<RemoteVideoProducer>>,
    sink: Option<Arc<DisplayingVideoSink>>,
    time_reader: Option<MediaTimeReader>,
    sender_id: u64,
    expected_requested_seek_id: u32,
    // Ticking that arrived before the sink did.
    ticking: Option<bool>,
}

struct Shared {
    connection: Arc<Connection<ClientEndpoint, ServerEndpoint>>,
    owner_thread_id: ThreadId,
    event_loop: EventLoopHandle,
    edge_states: Mutex<HashMap<u64, EdgeState>>,
    effects: Mutex<Vec<VideoPresentationClientEffect>>,
}

fn effects_for_host(effects: &[DisplayingVideoSinkEffect]) -> Vec<VideoPresentationSinkEffect> {
    let mut effects_for_host = Vec::new();
    for effect in effects {
        match effect {
            DisplayingVideoSinkEffect::PresentNeeded => {
                effects_for_host.push(VideoPresentationSinkEffect::PresentNeeded);
            }
            DisplayingVideoSinkEffect::FreshnessChanged => {
                effects_for_host.push(VideoPresentationSinkEffect::FreshnessChanged);
            }
            DisplayingVideoSinkEffect::Resize(_)
            | DisplayingVideoSinkEffect::StateChanged { .. }
            | DisplayingVideoSinkEffect::DeferStatusDispatch { .. } => {}
        }
    }
    effects_for_host
}

impl Shared {
    fn notify_sink_status(&self, edge_id: u64, status: PipelineStatus, checkpoint: PipelineCheckpoint) {
        assert!(self.owner_thread_id == std::thread::current().id());
        let mut requested_seek_id = 0;
        if let Some(edge_state) = self.edge_states.lock().unwrap().get(&edge_id) {
            requested_seek_id = edge_state.expected_requested_seek_id;
        }
        let _ = self.connection.post(server_messages::NotifySinkStatus {
            edge_id,
            status,
            requested_seek_id,
            checkpoint,
        });
    }

    fn apply_sink_effects(
        &self,
        weak_connection: &ThreadSafeWeakRef<Shared>,
        edge_id: u64,
        sink: &Arc<DisplayingVideoSink>,
        effects: &[DisplayingVideoSinkEffect],
    ) {
        for effect in effects {
            match *effect {
                DisplayingVideoSinkEffect::Resize(size) => {
                    let _ = self.connection.post(server_messages::NotifySinkResize {
                        edge_id,
                        width: size.width(),
                        height: size.height(),
                    });
                }
                DisplayingVideoSinkEffect::StateChanged { status, checkpoint } => {
                    self.notify_sink_status(edge_id, status, checkpoint);
                }
                DisplayingVideoSinkEffect::DeferStatusDispatch { seek_id } => {
                    let weak_sink = Arc::downgrade(sink);
                    let weak_connection = weak_connection.clone();
                    self.event_loop.deferred_invoke(move || {
                        let Some(sink) = weak_sink.upgrade() else {
                            return;
                        };
                        let state = sink.dispatch_deferred_status(seek_id);
                        let effects = sink.take_effects();
                        weak_connection.with_target(|connection| {
                            if let Some((status, checkpoint)) = state {
                                connection.notify_sink_status(edge_id, status, checkpoint);
                            }
                            connection.apply_sink_effects(&weak_connection, edge_id, &sink, &effects);
                            connection.queue_effects_for_host(edge_id, &sink, &effects);
                        });
                    });
                }
                DisplayingVideoSinkEffect::PresentNeeded | DisplayingVideoSinkEffect::FreshnessChanged => {}
            }
        }
    }

    fn queue_effects_for_host(
        &self,
        edge_id: u64,
        sink: &Arc<DisplayingVideoSink>,
        effects: &[DisplayingVideoSinkEffect],
    ) {
        let Some(handle) = self
            .edge_states
            .lock()
            .unwrap()
            .get(&edge_id)
            .filter(|edge_state| {
                edge_state
                    .reported_sink
                    .as_ref()
                    .is_some_and(|reported_sink| std::ptr::eq(reported_sink.as_ptr(), Arc::as_ptr(sink)))
            })
            .map(|edge_state| edge_state.handle)
        else {
            return;
        };
        let mut queued_effects = self.effects.lock().unwrap();
        for effect in effects_for_host(effects) {
            queued_effects.push(VideoPresentationClientEffect::Sink { handle, effect });
        }
    }
}

// The host's hold on the DisplayingVideoSink of an edge, which it ticks and draws.
#[derive(Clone)]
pub struct VideoPresentationSink {
    sink: Arc<DisplayingVideoSink>,
    edge_id: u64,
    weak_connection: ThreadSafeWeakRef<Shared>,
}

impl VideoPresentationSink {
    fn apply(&self, effects: &[DisplayingVideoSinkEffect]) -> Vec<VideoPresentationSinkEffect> {
        self.weak_connection.with_target(|connection| {
            connection.apply_sink_effects(&self.weak_connection, self.edge_id, &self.sink, effects);
        });
        effects_for_host(effects)
    }

    pub fn is_ticking(&self) -> bool {
        self.sink.is_ticking()
    }

    pub fn ticking_is_decided(&self) -> bool {
        self.sink.ticking_is_decided()
    }

    // Seeks the input to the clock's time if the current frame doesn't show it, whether or not the sink is ticking.
    #[must_use]
    pub fn catch_up_to_clock(&self) -> Vec<VideoPresentationSinkEffect> {
        self.sink.catch_up_to_clock();
        self.apply(&self.sink.take_effects())
    }

    // A catch-up that waits for data keeps the last frame shown until the data arrives, so it is not waited for.
    pub fn is_catching_up(&self) -> bool {
        self.sink.is_catching_up()
    }

    // Whether the frame may change if it is ticked.
    pub fn frame_is_up_to_date(&self) -> bool {
        self.sink.frame_is_up_to_date()
    }

    pub fn update(&self, now: MonotonicTime) -> VideoPresentationSinkUpdateResult {
        let result = self.sink.update(now);
        VideoPresentationSinkUpdateResult {
            new_frame_available: result.new_frame_available,
            may_require_updates: result.may_require_updates,
            effects: self.apply(&result.effects),
        }
    }

    pub fn current_frame(&self) -> Option<Arc<VideoFrame>> {
        self.sink.current_frame()
    }

    pub fn take_frame_counts(&self) -> DisplayingVideoSinkFrameCounts {
        self.sink.take_frame_counts()
    }
}

pub type SenderIdAllocator = Box<dyn Fn() -> u64 + Send>;

struct ConnectionState {
    shared: Arc<Shared>,
    weakable: ThreadSafeWeakable<Shared>,
    allocate_sender_id: SenderIdAllocator,
    next_edge_id: u64,
}

// The presentation-client end of the cross-process video presentation channel, hosted in the Compositor. It
// asks the producer-server to create edges, builds the consumer + DisplayingVideoSink for each, and hands the
// sink to the host (via the SinkReady effect) to tick and draw. Process-agnostic: host-specific work happens
// through the effects, never by referencing Compositor types here.
pub struct VideoPresentationClientConnection {
    state: ConnectionState,
}

impl VideoPresentationClientConnection {
    pub const MAX_EDGE_COUNT: usize = 64;

    // Each sender ID must be unique in the process. The slot's messages are to be dispatched to message_handler() on
    // the thread that made the connection, which must be the thread that runs the event loop's tasks.
    pub fn new(
        transport: Transport,
        event_loop: EventLoopHandle,
        allocate_sender_id: SenderIdAllocator,
        request_dispatch: impl Fn() + Send + Sync + 'static,
    ) -> (Self, VideoPresentationClientDispatcherSlot) {
        let (connection, dispatcher) = DispatcherSlot::connect(transport, request_dispatch);
        let shared = Arc::new(Shared {
            connection,
            owner_thread_id: std::thread::current().id(),
            event_loop,
            edge_states: Mutex::new(HashMap::new()),
            effects: Mutex::new(Vec::new()),
        });
        let connection = Self {
            state: ConnectionState {
                weakable: ThreadSafeWeakable::new(shared.clone()),
                shared,
                allocate_sender_id,
                next_edge_id: 1,
            },
        };
        (connection, dispatcher)
    }

    pub fn message_handler(&mut self) -> &mut (dyn video_presentation_client::Handler + 'static) {
        &mut self.state
    }

    // The effects of the messages dispatched and of the event loop's tasks run since they were last taken.
    #[must_use]
    pub fn take_effects(&mut self) -> Vec<VideoPresentationClientEffect> {
        std::mem::take(&mut self.state.shared.effects.lock().unwrap())
    }

    // Asks the producer-server to create an edge for the given sink, then reports the built DisplayingVideoSink with
    // a SinkReady effect once it arrives. The edge id correlating the request and reply is allocated and kept here.
    pub fn create_edge(&mut self, handle: VideoSinkHandle) -> ErrorOr<()> {
        let edge_id = {
            let mut edge_states = self.state.shared.edge_states.lock().unwrap();
            if edge_states.len() >= Self::MAX_EDGE_COUNT {
                return Err(Error::from_string_literal("Too many video edges"));
            }
            let edge_id = self.state.next_edge_id;
            self.state.next_edge_id = self.state.next_edge_id.wrapping_add(1);
            edge_states.insert(
                edge_id,
                EdgeState {
                    handle,
                    reported_sink: None,
                    consumer: None,
                    sink: None,
                    time_reader: None,
                    sender_id: (self.state.allocate_sender_id)(),
                    expected_requested_seek_id: 0,
                    ticking: None,
                },
            );
            edge_id
        };
        let _ = self.state.shared.connection.post(server_messages::CreateVideoEdge {
            video_sink_handle: handle,
            edge_id,
        });
        Ok(())
    }

    pub fn release_edge(&mut self, handle: VideoSinkHandle) {
        let shared = &self.state.shared;
        let mut edge_id_to_release = None;
        let mut consumer = None;
        for (edge_id, edge_state) in shared.edge_states.lock().unwrap().iter() {
            if edge_state.handle == handle {
                edge_id_to_release = Some(*edge_id);
                consumer = edge_state.consumer.clone();
                break;
            }
        }
        let Some(edge_id_to_release) = edge_id_to_release else {
            return;
        };
        if let Some(consumer) = consumer {
            consumer.stop_consuming();
        }
        let released_edge_state = shared.edge_states.lock().unwrap().remove(&edge_id_to_release);
        drop(released_edge_state);
        let _ = shared.connection.post(server_messages::ReleaseVideoEdge {
            edge_id: edge_id_to_release,
        });
    }
}

impl ConnectionState {
    fn die(&mut self) {
        self.weakable.revoke_weak_refs();
        let edge_states = std::mem::take(&mut *self.shared.edge_states.lock().unwrap());
        drop(edge_states);
    }

    fn consumer(&self, edge_id: u64) -> Option<Arc<RemoteVideoProducer>> {
        self.shared
            .edge_states
            .lock()
            .unwrap()
            .get(&edge_id)
            .and_then(|edge_state| edge_state.consumer.clone())
    }

    fn sink(&self, edge_id: u64) -> Option<Arc<DisplayingVideoSink>> {
        self.shared
            .edge_states
            .lock()
            .unwrap()
            .get(&edge_id)
            .and_then(|edge_state| edge_state.sink.clone())
    }

    fn apply_sink_effects(&self, edge_id: u64) {
        let Some(sink) = self.sink(edge_id) else {
            return;
        };
        let effects = sink.take_effects();
        self.shared
            .apply_sink_effects(&self.weakable.make_weak_ref(), edge_id, &sink, &effects);
        self.shared.queue_effects_for_host(edge_id, &sink, &effects);
    }
}

impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.weakable.revoke_weak_refs();
    }
}

impl video_presentation_client::Handler for ConnectionState {
    fn peer_disconnected(&mut self) {
        self.die();
    }

    fn video_edge_ready(&mut self, message: client_messages::VideoEdgeReady) -> Result<(), Misbehavior> {
        let client_messages::VideoEdgeReady { edge_id, time_reader } = message;
        if !self.shared.edge_states.lock().unwrap().contains_key(&edge_id) {
            return Ok(());
        }

        let weak_connection = self.weakable.make_weak_ref();
        let consumer_delegates = remote_video_producer::Delegates {
            request_start: {
                let weak_connection = weak_connection.clone();
                Box::new(move || {
                    weak_connection.with_target(|connection| {
                        let _ = connection.connection.post(server_messages::RequestStart { edge_id });
                    });
                })
            },
            request_suspend: {
                let weak_connection = weak_connection.clone();
                Box::new(move || {
                    weak_connection.with_target(|connection| {
                        let _ = connection.connection.post(server_messages::RequestSuspend { edge_id });
                    });
                })
            },
            request_seek: {
                let weak_connection = weak_connection.clone();
                Box::new(
                    move |timestamp: Duration, invalidate_held_data, newest_received_lend_id| {
                        weak_connection.with_target(|connection| {
                            let _ = connection.connection.post(server_messages::RequestSeek {
                                edge_id,
                                timestamp,
                                invalidate_held_data,
                                newest_received_lend_id,
                            });
                        });
                    },
                )
            },
        };
        let consumer = RemoteVideoProducer::create(consumer_delegates);

        let sink = DisplayingVideoSink::try_create(time_reader.clone()).unwrap();
        let input: Arc<dyn VideoProducer> = consumer.clone();
        sink.connect_input(&input).unwrap();

        let (handle, ticking, has_reported_ready) = {
            let mut edge_states = self.shared.edge_states.lock().unwrap();
            let Some(edge_state) = edge_states.get_mut(&edge_id) else {
                return Ok(());
            };
            edge_state.time_reader = Some(time_reader);
            let replaced_consumer = edge_state.consumer.replace(consumer);
            let replaced_sink = edge_state.sink.replace(sink.clone());
            let has_reported_ready = edge_state.reported_sink.is_some();
            if !has_reported_ready {
                edge_state.reported_sink = Some(Arc::downgrade(&sink));
            }
            let ticking = edge_state.ticking;
            let handle = edge_state.handle;
            drop(edge_states);
            drop(replaced_consumer);
            drop(replaced_sink);
            (handle, ticking, has_reported_ready)
        };
        if !has_reported_ready {
            self.shared
                .effects
                .lock()
                .unwrap()
                .push(VideoPresentationClientEffect::SinkReady {
                    handle,
                    sink: VideoPresentationSink {
                        sink: sink.clone(),
                        edge_id,
                        weak_connection,
                    },
                });
        }
        if let Some(ticking) = ticking {
            sink.set_ticking(ticking);
        }
        self.apply_sink_effects(edge_id);
        Ok(())
    }

    fn set_sink_ticking(&mut self, message: client_messages::SetSinkTicking) -> Result<(), Misbehavior> {
        let client_messages::SetSinkTicking { edge_id, ticking } = message;
        let sink = {
            let mut edge_states = self.shared.edge_states.lock().unwrap();
            let Some(edge_state) = edge_states.get_mut(&edge_id) else {
                return Ok(());
            };
            edge_state.ticking = Some(ticking);
            edge_state.sink.clone()
        };
        if let Some(sink) = sink {
            sink.set_ticking(ticking);
            self.apply_sink_effects(edge_id);
        }
        Ok(())
    }

    fn update_edge_time_reader(&mut self, message: client_messages::UpdateEdgeTimeReader) -> Result<(), Misbehavior> {
        let client_messages::UpdateEdgeTimeReader { edge_id, time_reader } = message;
        let sink = {
            let mut edge_states = self.shared.edge_states.lock().unwrap();
            let Some(edge_state) = edge_states.get_mut(&edge_id) else {
                return Ok(());
            };
            edge_state.time_reader = Some(time_reader.clone());
            edge_state.sink.clone()
        };
        if let Some(sink) = sink {
            sink.set_time_reader(time_reader);
        }
        Ok(())
    }

    fn lend_frame(&mut self, message: client_messages::LendFrame) -> Result<(), Misbehavior> {
        let client_messages::LendFrame {
            edge_id,
            lend_id,
            seek_id,
            metadata,
            pixels,
            attached_alpha_pixels,
        } = message;
        // The frame may be dropped on any thread.
        let release = {
            let weak_connection = self.weakable.make_weak_ref();
            move || {
                weak_connection.with_target(|connection| {
                    let _ = connection
                        .connection
                        .post(server_messages::ReleaseFrame { edge_id, lend_id });
                });
            }
        };

        let edge = self
            .shared
            .edge_states
            .lock()
            .unwrap()
            .get(&edge_id)
            .and_then(|edge_state| Some((edge_state.consumer.clone()?, edge_state.sender_id)));
        let Some((consumer, sender_id)) = edge else {
            release();
            return Ok(());
        };
        let frame_or_error = create_received_video_frame(
            &metadata,
            pixels,
            attached_alpha_pixels,
            sender_id,
            Some(Box::new(release)),
        );
        let frame = match frame_or_error {
            Ok(frame) => frame,
            Err(error) => {
                ak::dbgln!("VideoPresentation: Dropping a lent frame that does not fit its storage: {error}");
                return Ok(());
            }
        };
        // Every frame comes with a fresh mapping of its buffer, which is read in full to upload it.
        if let Some(pixel_mapping) = frame.storage().pixel_mapping() {
            let layout = frame
                .plane_layout_in_buffer()
                .expect("a received frame's layout was validated");
            populate_for_reading(pixel_mapping, layout.total_byte_count);
        }
        if let Some(attached_alpha) = frame.attached_alpha()
            && let Some(pixel_mapping) = attached_alpha.storage.pixel_mapping()
        {
            let layout = frame_plane_layout(
                frame.size().to_type(),
                attached_alpha.bit_depth,
                Subsampling::yuv420(),
                false,
            )
            .expect("a received frame's attached alpha was validated");
            populate_for_reading(pixel_mapping, layout.y_size);
        }
        consumer.receive_frame(lend_id, seek_id, frame);
        self.apply_sink_effects(edge_id);
        Ok(())
    }

    fn edge_status_changed(&mut self, message: client_messages::EdgeStatusChanged) -> Result<(), Misbehavior> {
        let client_messages::EdgeStatusChanged {
            edge_id,
            status,
            seek_id,
            checkpoint,
        } = message;
        if let Some(consumer) = self.consumer(edge_id) {
            consumer.receive_status(status, seek_id, checkpoint);
            self.apply_sink_effects(edge_id);
        }
        Ok(())
    }

    fn notify_clock_resumed(&mut self, message: client_messages::NotifyClockResumed) -> Result<(), Misbehavior> {
        let client_messages::NotifyClockResumed { edge_id } = message;
        if let Some(consumer) = self.consumer(edge_id) {
            consumer.notify_clock_resumed();
            self.apply_sink_effects(edge_id);
        }
        Ok(())
    }

    fn seek_sink(&mut self, message: client_messages::SeekSink) -> Result<(), Misbehavior> {
        let client_messages::SeekSink {
            edge_id,
            requested_seek_id,
            invalidate_held_data,
        } = message;
        let invalidate_held_data: InvalidateHeldData = invalidate_held_data;
        let (sink, current_time) = {
            let mut edge_states = self.shared.edge_states.lock().unwrap();
            let Some(edge_state) = edge_states.get_mut(&edge_id) else {
                return Ok(());
            };
            edge_state.expected_requested_seek_id = requested_seek_id;
            let (Some(sink), Some(time_reader)) = (&edge_state.sink, &edge_state.time_reader) else {
                return Ok(());
            };
            (sink.clone(), time_reader.current_time())
        };
        // The edge carries no timestamp so that seeking forward repeatedly doesn't cause the timestamps between the
        // seeks and the time reader to become discontinuous. Otherwise, DisplayingVideoSink::update() may read the time
        // for a seek that has not been processed yet, causing the sink to discard a frame that it needs to consult for
        // the incoming seek. With this fix, the spurious seek to the timestamp that was already read will simply hit
        // the cache anyway, so there is no harm here.
        sink.seek(current_time, invalidate_held_data);
        self.apply_sink_effects(edge_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests;

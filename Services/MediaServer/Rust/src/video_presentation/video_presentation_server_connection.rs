/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ipc_types::video_presentation_client::{self, messages as client_messages};
use crate::ipc_types::video_presentation_server::{self, messages as server_messages};
use crate::sinks::remote_video_sink::{Delegates, LentFrame, RemoteVideoSink};
use ak::error::ErrorOr;
use libipc_rust::transport::Transport;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{Connection, DispatchStatus, DispatcherSlot};
use libmedia_rust::gfx::Size;
use libmedia_rust::media_time::MediaTimeReader;
use libmedia_rust::thread_safe_weakable::ThreadSafeWeakable;
use libmedia_rust::video_sink_handle::VideoSinkHandle;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;

type ClientEndpoint = video_presentation_client::Endpoint;
type ServerEndpoint = video_presentation_server::Endpoint;

pub struct RemoteVideoEdge {
    pub sink: Arc<RemoteVideoSink>,
    pub time_reader: MediaTimeReader,
}

// PlaybackManager's registry of video sink handles, which the connection that hosts their edges calls. Every method is
// called on the connection's thread. A method may call the delegates of the edge's pump before it returns.
pub trait PlaybackManagerVideoEdges {
    fn has_video_sink_handle(&self, handle: VideoSinkHandle) -> bool;
    // The edge is created unattached, so the caller can transmit it to its consumer before the pump
    // can produce any traffic; attach_video_edge() then starts the flow.
    fn create_video_edge(&self, handle: VideoSinkHandle, delegates: Delegates) -> ErrorOr<RemoteVideoEdge>;
    fn attach_video_edge(&self, handle: VideoSinkHandle, pump: &Arc<RemoteVideoSink>);
    fn release_video_edge(&self, handle: VideoSinkHandle, released_sink: &Arc<RemoteVideoSink>);
}

struct EdgeState {
    pump: Arc<RemoteVideoSink>,
    handle: VideoSinkHandle,
    actual_requested_seek_id: u32,
}

struct Shared {
    connection: Arc<Connection<ServerEndpoint, ClientEndpoint>>,
    owner_thread_id: ThreadId,
    edge_states: Mutex<HashMap<u64, EdgeState>>,
}

struct ConnectionState {
    shared: Arc<Shared>,
    weakable: ThreadSafeWeakable<Shared>,
    playback_manager: Box<dyn PlaybackManagerVideoEdges>,
    has_died: bool,

    released_edge_pumps_with_lent_frames: HashMap<u64, Arc<RemoteVideoSink>>,
    handles_with_edges: HashSet<VideoSinkHandle>,
    pending_edge_ids_by_handle: HashMap<VideoSinkHandle, u64>,
    pending_edge_handles_by_edge_id: HashMap<u64, VideoSinkHandle>,
}

// The producer-server end of the cross-process video presentation channel, hosted in the process that owns the
// producers, MediaServer. It builds a RemoteVideoSink pump per edge on request, ships the edge's shared-memory handles
// to the presentation client, and routes the consumer's demands to the pump.
pub struct VideoPresentationServerConnection {
    state: ConnectionState,
    dispatcher: DispatcherSlot<ServerEndpoint, ClientEndpoint>,
}

impl VideoPresentationServerConnection {
    // request_dispatch is to get dispatch_arrived() called on the thread that made the connection.
    pub fn new(
        transport: Transport,
        playback_manager: Box<dyn PlaybackManagerVideoEdges>,
        request_dispatch: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (connection, dispatcher) = DispatcherSlot::connect(transport, request_dispatch);
        let shared = Arc::new(Shared {
            connection,
            owner_thread_id: std::thread::current().id(),
            edge_states: Mutex::new(HashMap::new()),
        });
        Self {
            state: ConnectionState {
                weakable: ThreadSafeWeakable::new(shared.clone()),
                shared,
                playback_manager,
                has_died: false,
                released_edge_pumps_with_lent_frames: HashMap::new(),
                handles_with_edges: HashSet::new(),
                pending_edge_ids_by_handle: HashMap::new(),
                pending_edge_handles_by_edge_id: HashMap::new(),
            },
            dispatcher,
        }
    }

    pub fn dispatch_arrived(&mut self) -> DispatchStatus {
        self.dispatcher.dispatch_arrived(&mut self.state)
    }

    pub fn shutdown(&mut self) {
        if self.state.has_died {
            return;
        }
        self.dispatcher.close();
        self.state.die();
    }

    // The presentation client may ask for an edge before the handle's registration reaches this process over another
    // connection; such a request waits here until the host reports the registration of its handle.
    pub fn retry_pending_video_edge(&mut self, video_sink_handle: VideoSinkHandle) {
        if !self.state.playback_manager.has_video_sink_handle(video_sink_handle) {
            return;
        }
        let Some(edge_id) = self.state.pending_edge_ids_by_handle.remove(&video_sink_handle) else {
            return;
        };
        self.state.pending_edge_handles_by_edge_id.remove(&edge_id);
        self.state.create_registered_video_edge(video_sink_handle, edge_id);
    }
}

impl ConnectionState {
    fn die(&mut self) {
        self.has_died = true;
        self.weakable.revoke_weak_refs();
        let edge_states = std::mem::take(&mut *self.shared.edge_states.lock().unwrap());
        for edge_state in edge_states.values() {
            self.playback_manager
                .release_video_edge(edge_state.handle, &edge_state.pump);
        }
        drop(edge_states);
        self.released_edge_pumps_with_lent_frames.clear();
        self.handles_with_edges.clear();
        self.pending_edge_ids_by_handle.clear();
        self.pending_edge_handles_by_edge_id.clear();
    }

    fn pump(&self, edge_id: u64) -> Option<Arc<RemoteVideoSink>> {
        self.shared
            .edge_states
            .lock()
            .unwrap()
            .get(&edge_id)
            .map(|edge_state| edge_state.pump.clone())
    }

    fn create_registered_video_edge(&mut self, video_sink_handle: VideoSinkHandle, edge_id: u64) {
        let weak_connection = self.weakable.make_weak_ref();

        let delegates = Delegates {
            send_frame: {
                let weak_connection = weak_connection.clone();
                Box::new(move |lent_frame: LentFrame| {
                    weak_connection.with_target(|connection| {
                        let _ = connection.connection.post(client_messages::LendFrame {
                            edge_id,
                            lend_id: lent_frame.lend_id,
                            seek_id: lent_frame.seek_id,
                            metadata: lent_frame.metadata,
                            pixels: lent_frame.pixels,
                            attached_alpha_pixels: lent_frame.attached_alpha_pixels,
                        });
                    });
                })
            },
            send_status: {
                let weak_connection = weak_connection.clone();
                Box::new(move |status, seek_id, checkpoint| {
                    weak_connection.with_target(|connection| {
                        let _ = connection.connection.post(client_messages::EdgeStatusChanged {
                            edge_id,
                            status,
                            seek_id,
                            checkpoint,
                        });
                    });
                })
            },
            notify_clock_resumed: {
                let weak_connection = weak_connection.clone();
                Box::new(move || {
                    weak_connection.with_target(|connection| {
                        let _ = connection
                            .connection
                            .post(client_messages::NotifyClockResumed { edge_id });
                    });
                })
            },
            transmit_seek: {
                let weak_connection = weak_connection.clone();
                Box::new(move |invalidate_held_data| {
                    weak_connection.with_target(|connection| {
                        assert!(connection.owner_thread_id == std::thread::current().id());
                        let requested_seek_id = {
                            let mut edge_states = connection.edge_states.lock().unwrap();
                            let Some(edge_state) = edge_states.get_mut(&edge_id) else {
                                return;
                            };
                            edge_state.actual_requested_seek_id = edge_state.actual_requested_seek_id.wrapping_add(1);
                            edge_state.actual_requested_seek_id
                        };
                        let _ = connection.connection.post(client_messages::SeekSink {
                            edge_id,
                            requested_seek_id,
                            invalidate_held_data,
                        });
                    });
                })
            },
            transmit_time_reader: {
                let weak_connection = weak_connection.clone();
                Box::new(move |time_reader: &MediaTimeReader| {
                    weak_connection.with_target(|connection| {
                        assert!(connection.owner_thread_id == std::thread::current().id());
                        if !connection.edge_states.lock().unwrap().contains_key(&edge_id) {
                            return;
                        }
                        let _ = connection.connection.post(client_messages::UpdateEdgeTimeReader {
                            edge_id,
                            time_reader: time_reader.clone(),
                        });
                    });
                })
            },
            transmit_ticking: Box::new(move |ticking| {
                weak_connection.with_target(|connection| {
                    assert!(connection.owner_thread_id == std::thread::current().id());
                    if !connection.edge_states.lock().unwrap().contains_key(&edge_id) {
                        return;
                    }
                    let _ = connection
                        .connection
                        .post(client_messages::SetSinkTicking { edge_id, ticking });
                });
            }),
        };

        let remote_edge = self
            .playback_manager
            .create_video_edge(video_sink_handle, delegates)
            .expect("the edge of a registered video sink handle is created");

        self.shared.edge_states.lock().unwrap().insert(
            edge_id,
            EdgeState {
                pump: remote_edge.sink.clone(),
                handle: video_sink_handle,
                actual_requested_seek_id: 0,
            },
        );
        self.handles_with_edges.insert(video_sink_handle);
        let _ = self.shared.connection.post(client_messages::VideoEdgeReady {
            edge_id,
            time_reader: remote_edge.time_reader,
        });
        self.playback_manager
            .attach_video_edge(video_sink_handle, &remote_edge.sink);
    }
}

impl Drop for ConnectionState {
    fn drop(&mut self) {
        if !self.has_died {
            self.die();
        }
    }
}

impl video_presentation_server::Handler for ConnectionState {
    fn peer_disconnected(&mut self) {
        if !self.has_died {
            self.die();
        }
    }

    fn create_video_edge(&mut self, message: server_messages::CreateVideoEdge) -> Result<(), Misbehavior> {
        let server_messages::CreateVideoEdge {
            video_sink_handle,
            edge_id,
        } = message;
        if self.shared.edge_states.lock().unwrap().contains_key(&edge_id)
            || self.pending_edge_handles_by_edge_id.contains_key(&edge_id)
        {
            return Err(Misbehavior("create_video_edge: edge ID already exists"));
        }
        if self.handles_with_edges.contains(&video_sink_handle) {
            return Err(Misbehavior("create_video_edge: video sink handle already has an edge"));
        }
        if self.pending_edge_ids_by_handle.contains_key(&video_sink_handle) {
            return Err(Misbehavior(
                "create_video_edge: video sink handle already has a pending edge",
            ));
        }

        if !self.playback_manager.has_video_sink_handle(video_sink_handle) {
            self.pending_edge_ids_by_handle.insert(video_sink_handle, edge_id);
            self.pending_edge_handles_by_edge_id.insert(edge_id, video_sink_handle);
            return Ok(());
        }
        self.create_registered_video_edge(video_sink_handle, edge_id);
        Ok(())
    }

    fn release_video_edge(&mut self, message: server_messages::ReleaseVideoEdge) -> Result<(), Misbehavior> {
        let server_messages::ReleaseVideoEdge { edge_id } = message;
        if let Some(pending_handle) = self.pending_edge_handles_by_edge_id.remove(&edge_id) {
            self.pending_edge_ids_by_handle.remove(&pending_handle);
        }
        let Some(edge_state) = self.shared.edge_states.lock().unwrap().remove(&edge_id) else {
            return Ok(());
        };
        let handle = edge_state.handle;
        self.handles_with_edges.remove(&handle);
        let pump = edge_state.pump;
        self.playback_manager.release_video_edge(handle, &pump);

        pump.stop();
        if pump.has_lent_frames() {
            self.released_edge_pumps_with_lent_frames.insert(edge_id, pump);
        }
        Ok(())
    }

    fn request_start(&mut self, message: server_messages::RequestStart) -> Result<(), Misbehavior> {
        if let Some(pump) = self.pump(message.edge_id) {
            pump.start_input();
        }
        Ok(())
    }

    fn request_suspend(&mut self, message: server_messages::RequestSuspend) -> Result<(), Misbehavior> {
        if let Some(pump) = self.pump(message.edge_id) {
            pump.suspend_input();
        }
        Ok(())
    }

    fn request_seek(&mut self, message: server_messages::RequestSeek) -> Result<(), Misbehavior> {
        let server_messages::RequestSeek {
            edge_id,
            timestamp,
            invalidate_held_data,
            newest_received_lend_id,
        } = message;
        if let Some(pump) = self.pump(edge_id) {
            pump.seek_upstream(timestamp, invalidate_held_data, newest_received_lend_id);
        }
        Ok(())
    }

    fn release_frame(&mut self, message: server_messages::ReleaseFrame) -> Result<(), Misbehavior> {
        let server_messages::ReleaseFrame { edge_id, lend_id } = message;
        if let Some(pump) = self.pump(edge_id) {
            pump.release_frame(lend_id);
            return Ok(());
        }
        let Some(released_pump) = self.released_edge_pumps_with_lent_frames.get(&edge_id) else {
            return Ok(());
        };
        released_pump.release_frame(lend_id);
        if !released_pump.has_lent_frames() {
            self.released_edge_pumps_with_lent_frames.remove(&edge_id);
        }
        Ok(())
    }

    fn notify_sink_status(&mut self, message: server_messages::NotifySinkStatus) -> Result<(), Misbehavior> {
        let server_messages::NotifySinkStatus {
            edge_id,
            status,
            requested_seek_id,
            checkpoint,
        } = message;
        let pump = {
            let edge_states = self.shared.edge_states.lock().unwrap();
            let Some(edge_state) = edge_states.get(&edge_id) else {
                return Ok(());
            };
            if requested_seek_id != edge_state.actual_requested_seek_id {
                return Ok(());
            }
            edge_state.pump.clone()
        };
        pump.report_remote_status(status, checkpoint);
        Ok(())
    }

    fn notify_sink_resize(&mut self, message: server_messages::NotifySinkResize) -> Result<(), Misbehavior> {
        let server_messages::NotifySinkResize { edge_id, width, height } = message;
        let Some(pump) = self.pump(edge_id) else {
            return Ok(());
        };
        pump.report_remote_resize(Size::<u32>::new(width, height));
        Ok(())
    }
}

#[cfg(test)]
mod tests;

/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::tests::*;
use ak::error::Error;
use ak::time::Duration;
use libmedia_rust::invalidate_held_data::InvalidateHeldData;
use libmedia_rust::media_time::MediaTimeProgression;
use libmedia_rust::pipeline_status::{PipelineCheckpoint, PipelineStatus};
use libmedia_rust::producers::video_producer::VideoProducer;
use libmedia_rust::sinks::video_sink::VideoSink;
use libmedia_rust::sinks::video_sink_ticking::VideoSinkTicking;
use libmedia_rust::video_presentation::video_presentation_client_connection::{
    VideoPresentationClientConnection, VideoPresentationClientDispatcherSlot, VideoPresentationClientEffect,
    VideoPresentationSink, VideoPresentationSinkEffect,
};
use libmedia_rust::video_sink_handle::allocate_video_sink_handle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

struct TestVideoTrack {
    producer: Arc<ScriptedVideoProducer>,
    ticking: VideoSinkTicking,
    video_sink: Option<Arc<RemoteVideoSink>>,
}

#[derive(Default)]
struct TestPlaybackManagerState {
    tracks: HashMap<VideoSinkHandle, TestVideoTrack>,
    sink_statuses: Vec<(PipelineStatus, PipelineCheckpoint)>,
    sink_sizes: Vec<Size<u32>>,
}

// Stands in for PlaybackManager and its registry of video sink handles: it attaches the pump of a handle's edge to the
// handle's producer, passes on the ticking decided for the handle, and records what the pump reports.
struct TestPlaybackManager {
    clock: Mutex<AnchoredClock>,
    state: Arc<Mutex<TestPlaybackManagerState>>,
}

impl TestPlaybackManager {
    fn create() -> Arc<Self> {
        Arc::new(Self {
            clock: Mutex::new(AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped)),
            state: Arc::default(),
        })
    }

    fn reserve_video_sink_handle(&self) -> (VideoSinkHandle, Arc<ScriptedVideoProducer>) {
        let handle = allocate_video_sink_handle();
        let producer = ScriptedVideoProducer::create();
        self.state.lock().unwrap().tracks.insert(
            handle,
            TestVideoTrack {
                producer: producer.clone(),
                ticking: VideoSinkTicking::Undecided,
                video_sink: None,
            },
        );
        (handle, producer)
    }

    fn set_video_sink_ticking(&self, handle: VideoSinkHandle, ticking: bool) {
        let video_sink = {
            let mut state = self.state.lock().unwrap();
            let Some(track) = state.tracks.get_mut(&handle) else {
                return;
            };
            let new_ticking = if ticking {
                VideoSinkTicking::Yes
            } else {
                VideoSinkTicking::No
            };
            if track.ticking == new_ticking {
                return;
            }
            track.ticking = new_ticking;
            track.video_sink.clone()
        };
        if let Some(video_sink) = video_sink {
            video_sink.set_ticking(ticking);
        }
    }

    fn video_sink(&self, handle: VideoSinkHandle) -> Option<Arc<RemoteVideoSink>> {
        self.state.lock().unwrap().tracks[&handle].video_sink.clone()
    }

    fn track_is_enabled(&self, handle: VideoSinkHandle) -> bool {
        self.video_sink(handle).is_some()
    }

    fn sink_statuses(&self) -> Vec<(PipelineStatus, PipelineCheckpoint)> {
        self.state.lock().unwrap().sink_statuses.clone()
    }

    fn sink_sizes(&self) -> Vec<Size<u32>> {
        self.state.lock().unwrap().sink_sizes.clone()
    }

    fn disconnect_video_sink(producer: &Arc<ScriptedVideoProducer>, video_sink: &Arc<RemoteVideoSink>) {
        let input: Arc<dyn VideoProducer> = producer.clone();
        video_sink.set_state_change_handler(None);
        video_sink.set_resize_handler(None);
        video_sink.disconnect_input(&input);
    }
}

struct TestPlaybackManagerVideoEdges(Arc<TestPlaybackManager>);

impl PlaybackManagerVideoEdges for TestPlaybackManagerVideoEdges {
    fn has_video_sink_handle(&self, handle: VideoSinkHandle) -> bool {
        self.0.state.lock().unwrap().tracks.contains_key(&handle)
    }

    fn create_video_edge(&self, handle: VideoSinkHandle, delegates: Delegates) -> ErrorOr<RemoteVideoEdge> {
        if !self.has_video_sink_handle(handle) {
            return Err(Error::from_string_literal(
                "No playback manager registered for video sink handle",
            ));
        }

        let pump = RemoteVideoSink::create(delegates)?;
        Ok(RemoteVideoEdge {
            sink: pump,
            time_reader: self.0.clock.lock().unwrap().reader(),
        })
    }

    fn attach_video_edge(&self, handle: VideoSinkHandle, pump: &Arc<RemoteVideoSink>) {
        let (producer, ticking, replaced_video_sink) = {
            let mut state = self.0.state.lock().unwrap();
            let Some(track) = state.tracks.get_mut(&handle) else {
                return;
            };
            (
                track.producer.clone(),
                track.ticking,
                track.video_sink.replace(pump.clone()),
            )
        };
        if let Some(replaced_video_sink) = replaced_video_sink {
            TestPlaybackManager::disconnect_video_sink(&producer, &replaced_video_sink);
        }
        let state = self.0.state.clone();
        pump.set_state_change_handler(Some(Box::new(move |status, checkpoint| {
            state.lock().unwrap().sink_statuses.push((status, checkpoint));
        })));
        let state = self.0.state.clone();
        pump.set_resize_handler(Some(Box::new(move |size| {
            state.lock().unwrap().sink_sizes.push(size);
        })));
        let input: Arc<dyn VideoProducer> = producer;
        pump.connect_input(&input).unwrap();
        if ticking != VideoSinkTicking::Undecided {
            pump.set_ticking(ticking == VideoSinkTicking::Yes);
        }
    }

    fn release_video_edge(&self, handle: VideoSinkHandle, released_sink: &Arc<RemoteVideoSink>) {
        let producer = {
            let mut state = self.0.state.lock().unwrap();
            let Some(track) = state.tracks.get_mut(&handle) else {
                return;
            };
            if !track
                .video_sink
                .as_ref()
                .is_some_and(|video_sink| Arc::ptr_eq(video_sink, released_sink))
            {
                return;
            }
            track.video_sink = None;
            track.producer.clone()
        };
        TestPlaybackManager::disconnect_video_sink(&producer, released_sink);
    }
}

// The two ends of a channel over a pair of transports, with the test as the host of both.
struct TestChannel {
    event_loop: Arc<ManuallyPumpedEventLoop>,
    server: VideoPresentationServerConnection,
    server_dispatch_requests: mpsc::Receiver<()>,
    server_is_closed: bool,
    client: VideoPresentationClientConnection,
    client_dispatcher: VideoPresentationClientDispatcherSlot,
    client_dispatch_requests: mpsc::Receiver<()>,
    ready_sinks: HashMap<VideoSinkHandle, VideoPresentationSink>,
    present_needed_count: usize,
}

impl TestChannel {
    fn create(manager: &Arc<TestPlaybackManager>) -> Self {
        Self::create_for(
            ManuallyPumpedEventLoop::create(),
            Box::new(TestPlaybackManagerVideoEdges(manager.clone())),
        )
    }

    fn create_for(
        event_loop: Arc<ManuallyPumpedEventLoop>,
        playback_manager: Box<dyn PlaybackManagerVideoEdges>,
    ) -> Self {
        let (server_transport, client_handle) = Transport::create_paired().unwrap();
        let client_transport = Transport::from_handle(client_handle).unwrap();

        let (server_dispatch_request_sender, server_dispatch_requests) = mpsc::channel();
        let server = VideoPresentationServerConnection::new(server_transport, playback_manager, move || {
            let _ = server_dispatch_request_sender.send(());
        });
        let (client_dispatch_request_sender, client_dispatch_requests) = mpsc::channel();
        let next_sender_id = AtomicU64::new(1);
        let (client, client_dispatcher) = VideoPresentationClientConnection::new(
            client_transport,
            event_loop.handle(),
            Box::new(move || next_sender_id.fetch_add(1, Ordering::Relaxed)),
            move || {
                let _ = client_dispatch_request_sender.send(());
            },
        );
        Self {
            event_loop,
            server,
            server_dispatch_requests,
            server_is_closed: false,
            client,
            client_dispatcher,
            client_dispatch_requests,
            ready_sinks: HashMap::new(),
            present_needed_count: 0,
        }
    }

    fn pump(&mut self) {
        while self.server_dispatch_requests.try_recv().is_ok() {
            if self.server.dispatch_arrived() == DispatchStatus::Closed {
                self.server_is_closed = true;
            }
        }
        while self.client_dispatch_requests.try_recv().is_ok() {
            self.client_dispatcher.dispatch_arrived(self.client.message_handler());
        }
        self.event_loop.pump();
        for effect in self.client.take_effects() {
            match effect {
                VideoPresentationClientEffect::SinkReady { handle, sink } => {
                    self.ready_sinks.insert(handle, sink);
                }
                VideoPresentationClientEffect::Sink {
                    effect: VideoPresentationSinkEffect::PresentNeeded,
                    ..
                } => self.present_needed_count += 1,
                VideoPresentationClientEffect::Sink { .. } => {}
            }
        }
    }

    fn spin_until(&mut self, mut condition: impl FnMut(&mut Self) -> bool) -> bool {
        let time_limit = TimeLimit::start_with_limit(Duration::from_seconds(2));
        while !time_limit.has_passed() {
            if condition(self) {
                return true;
            }
            self.pump();
            std::thread::yield_now();
        }
        condition(self)
    }

    #[cfg(cpp_media_libraries)]
    fn sink_is_ticking(&self, handle: VideoSinkHandle) -> bool {
        self.ready_sinks
            .get(&handle)
            .is_some_and(VideoPresentationSink::is_ticking)
    }
}

// An edge asked for before its handle is registered waits for the registration, and is created when the host reports
// the registration of its handle.
#[test]
fn pending_video_edges_wait_for_their_handle_to_be_registered() {
    let manager = TestPlaybackManager::create();
    let mut channel = TestChannel::create(&manager);

    let unregistered_handle = allocate_video_sink_handle();
    let other_unregistered_handle = allocate_video_sink_handle();
    channel.client.create_edge(unregistered_handle).unwrap();
    channel.client.create_edge(other_unregistered_handle).unwrap();
    assert!(channel.spin_until(|channel| channel.server.state.pending_edge_ids_by_handle.len() == 2));
    channel.server.retry_pending_video_edge(unregistered_handle);
    assert_eq!(channel.server.state.pending_edge_ids_by_handle.len(), 2);
    assert!(channel.ready_sinks.is_empty());

    manager.state.lock().unwrap().tracks.insert(
        unregistered_handle,
        TestVideoTrack {
            producer: ScriptedVideoProducer::create(),
            ticking: VideoSinkTicking::Undecided,
            video_sink: None,
        },
    );
    channel.server.retry_pending_video_edge(other_unregistered_handle);
    assert_eq!(channel.server.state.pending_edge_ids_by_handle.len(), 2);
    channel.server.retry_pending_video_edge(unregistered_handle);
    assert_eq!(
        channel
            .server
            .state
            .pending_edge_ids_by_handle
            .keys()
            .collect::<Vec<_>>(),
        [&other_unregistered_handle]
    );
    assert_eq!(channel.server.state.pending_edge_handles_by_edge_id.len(), 1);
    assert!(channel.spin_until(|channel| channel.ready_sinks.contains_key(&unregistered_handle)));
    assert!(manager.track_is_enabled(unregistered_handle));
    assert!(!channel.ready_sinks.contains_key(&other_unregistered_handle));
}

#[test]
fn pending_video_edges_are_not_created_after_the_connection_dies() {
    let manager = TestPlaybackManager::create();
    let mut channel = TestChannel::create(&manager);

    let unregistered_handle = allocate_video_sink_handle();
    channel.client.create_edge(unregistered_handle).unwrap();
    assert!(channel.spin_until(|channel| channel.server.state.pending_edge_ids_by_handle.len() == 1));
    channel.server.shutdown();

    manager.state.lock().unwrap().tracks.insert(
        unregistered_handle,
        TestVideoTrack {
            producer: ScriptedVideoProducer::create(),
            ticking: VideoSinkTicking::Undecided,
            video_sink: None,
        },
    );
    channel.server.retry_pending_video_edge(unregistered_handle);
    assert!(!manager.track_is_enabled(unregistered_handle));
}

// Frames cross the channel to the sink that shows them, the sink's size and status come back to the pump under the
// requested seek ID that the pump last sent, and the frames stay lent past the release of their edge, until the last
// of them is dropped, on whichever thread.
#[test]
fn video_presentation_channel_lends_frames_and_takes_them_back() {
    let manager = TestPlaybackManager::create();
    let (handle, producer) = manager.reserve_video_sink_handle();
    producer.append_frame(create_test_frame(Duration::zero(), Duration::from_milliseconds(100)));
    producer.append_frame(create_test_frame(
        Duration::from_milliseconds(100),
        Duration::from_milliseconds(100),
    ));
    manager.set_video_sink_ticking(handle, true);

    let mut channel = TestChannel::create(&manager);
    channel.client.create_edge(handle).unwrap();
    assert!(channel.spin_until(|channel| {
        channel
            .ready_sinks
            .get(&handle)
            .is_some_and(|sink| sink.current_frame().is_some())
    }));
    let sink = channel.ready_sinks.remove(&handle).unwrap();
    assert_eq!(sink.current_frame().unwrap().timestamp(), Duration::zero());
    assert!(channel.present_needed_count > 0);
    assert_eq!(producer.start_count(), 1);
    assert_eq!(producer.seek_count(), 1);
    assert_eq!(producer.last_seek_timestamp(), Some(Duration::zero()));

    assert!(channel.spin_until(|_| manager.sink_statuses().len() == 1));
    assert_eq!(manager.sink_statuses()[0].0, PipelineStatus::HaveData);
    assert!(channel.spin_until(|_| manager.sink_sizes().len() == 1));
    assert_eq!(manager.sink_sizes()[0], Size::<u32>::new(2, 2));

    let pump = manager.video_sink(handle).unwrap();
    pump.seek(Duration::zero(), InvalidateHeldData::No);
    assert!(channel.spin_until(|_| manager.sink_statuses().len() == 2));
    assert_eq!(manager.sink_statuses()[1].0, PipelineStatus::HaveData);
    assert_eq!(producer.seek_count(), 1);

    channel.client.release_edge(handle);
    assert!(channel.spin_until(|channel| { channel.server.state.released_edge_pumps_with_lent_frames.len() == 1 }));
    assert!(!manager.track_is_enabled(handle));
    assert!(pump.has_lent_frames());

    std::thread::spawn(move || drop(sink)).join().unwrap();
    assert!(channel.spin_until(|channel| { channel.server.state.released_edge_pumps_with_lent_frames.is_empty() }));
    assert!(!pump.has_lent_frames());
}

#[test]
fn a_dropped_video_presentation_server_releases_its_edges() {
    let manager = TestPlaybackManager::create();
    let (handle, _) = manager.reserve_video_sink_handle();
    let mut channel = TestChannel::create(&manager);
    channel.client.create_edge(handle).unwrap();
    assert!(channel.spin_until(|_| manager.track_is_enabled(handle)));

    drop(channel);
    assert!(!manager.track_is_enabled(handle));
}

// A peer that asks for an edge under an ID or for a handle that has one already loses its connection, which releases
// the edges it had.
#[test]
fn video_presentation_server_closes_the_connection_of_a_peer_that_repeats_an_edge() {
    for repeats_edge_id in [true, false] {
        let manager = TestPlaybackManager::create();
        let (handle, _) = manager.reserve_video_sink_handle();
        let (other_handle, _) = manager.reserve_video_sink_handle();

        let (server_transport, peer_handle) = Transport::create_paired().unwrap();
        let (peer, _peer_dispatcher) =
            Connection::<ClientEndpoint, ServerEndpoint>::new(Transport::from_handle(peer_handle).unwrap(), |_| {});
        let (dispatch_request_sender, dispatch_requests) = mpsc::channel();
        let mut server = VideoPresentationServerConnection::new(
            server_transport,
            Box::new(TestPlaybackManagerVideoEdges(manager.clone())),
            move || {
                let _ = dispatch_request_sender.send(());
            },
        );

        peer.post(server_messages::CreateVideoEdge {
            video_sink_handle: handle,
            edge_id: 1,
        })
        .unwrap();
        // The first edge is seen before the second message is sent, which closes the connection.
        while !manager.track_is_enabled(handle) {
            dispatch_requests
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            assert_eq!(server.dispatch_arrived(), DispatchStatus::Open);
        }
        if repeats_edge_id {
            peer.post(server_messages::CreateVideoEdge {
                video_sink_handle: other_handle,
                edge_id: 1,
            })
            .unwrap();
        } else {
            peer.post(server_messages::CreateVideoEdge {
                video_sink_handle: handle,
                edge_id: 2,
            })
            .unwrap();
        }

        let mut status = DispatchStatus::Open;
        while status == DispatchStatus::Open {
            dispatch_requests
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            status = server.dispatch_arrived();
        }
        assert!(!manager.track_is_enabled(handle));
        assert!(!manager.track_is_enabled(other_handle));
        assert!(server.state.shared.edge_states.lock().unwrap().is_empty());
    }
}

struct VideoEdgesThatCannotBeCreated;

impl PlaybackManagerVideoEdges for VideoEdgesThatCannotBeCreated {
    fn has_video_sink_handle(&self, _: VideoSinkHandle) -> bool {
        true
    }

    fn create_video_edge(&self, _: VideoSinkHandle, _: Delegates) -> ErrorOr<RemoteVideoEdge> {
        Err(Error::from_string_literal("Unable to start the pump"))
    }

    fn attach_video_edge(&self, _: VideoSinkHandle, _: &Arc<RemoteVideoSink>) {}

    fn release_video_edge(&self, _: VideoSinkHandle, _: &Arc<RemoteVideoSink>) {}
}

#[test]
#[should_panic(expected = "the edge of a registered video sink handle is created")]
fn a_video_edge_that_cannot_be_created_is_fatal() {
    let mut channel = TestChannel::create_for(
        ManuallyPumpedEventLoop::create(),
        Box::new(VideoEdgesThatCannotBeCreated),
    );
    channel.client.create_edge(allocate_video_sink_handle()).unwrap();
    channel.spin_until(|_| false);
}

#[cfg(cpp_media_libraries)]
mod with_cpp_media_libraries;

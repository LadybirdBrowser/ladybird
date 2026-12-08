/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::color::color_metadata::ColorMetadata;
use crate::gfx::IntSize;
use crate::media_time::MediaTimeProgression;
use crate::subsampling::Subsampling;
use crate::test_support::{AnchoredClock, create_test_frame_pixels};
use crate::video_frame_metadata::VideoFrameMetadata;
use crate::video_sink_handle::allocate_video_sink_handle;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libipc_rust::{DispatchStatus, Dispatcher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;

// A client connection whose peer is the test, which reads what the client sends and sends what a server would.
struct TestClient {
    client: VideoPresentationClientConnection,
    dispatcher: VideoPresentationClientDispatcherSlot,
    dispatch_requests: mpsc::Receiver<()>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
    peer: Arc<Connection<ServerEndpoint, ClientEndpoint>>,
    peer_dispatcher: Dispatcher<ServerEndpoint, ClientEndpoint>,
    is_closed: bool,
}

impl TestClient {
    fn create() -> Self {
        let (transport, peer_handle) = Transport::create_paired().unwrap();
        let (peer, peer_dispatcher) = Connection::new(Transport::from_handle(peer_handle).unwrap(), |_| {});
        let event_loop = ManuallyPumpedEventLoop::create();
        let (dispatch_request_sender, dispatch_requests) = mpsc::channel();
        let next_sender_id = AtomicU64::new(1);
        let (client, dispatcher) = VideoPresentationClientConnection::new(
            transport,
            event_loop.handle(),
            Box::new(move || next_sender_id.fetch_add(1, Ordering::Relaxed)),
            move || {
                let _ = dispatch_request_sender.send(());
            },
        );
        Self {
            client,
            dispatcher,
            dispatch_requests,
            event_loop,
            peer,
            peer_dispatcher,
            is_closed: false,
        }
    }

    fn pump(&mut self) {
        while self.dispatch_requests.try_recv().is_ok() {
            let status = self.dispatcher.dispatch_arrived(self.client.message_handler());
            if status == DispatchStatus::Closed {
                self.is_closed = true;
            }
        }
        self.event_loop.pump();
    }

    fn pump_until(&mut self, mut condition: impl FnMut(&mut Self) -> bool) {
        let deadline = MonotonicTime::now() + Duration::from_seconds(10);
        while !condition(self) {
            assert!(MonotonicTime::now() < deadline);
            self.pump();
            std::thread::yield_now();
        }
    }

    fn next_message_from_client(&mut self) -> video_presentation_server::Message {
        let mut message = None;
        self.pump_until(|test| {
            message = test.peer_dispatcher.next_message().unwrap();
            message.is_some()
        });
        message.unwrap()
    }

    fn take_effects_once_any(&mut self) -> Vec<VideoPresentationClientEffect> {
        let mut effects = Vec::new();
        self.pump_until(|test| {
            effects = test.client.take_effects();
            !effects.is_empty()
        });
        effects
    }

    fn lend_frame(&self, edge_id: u64, lend_id: u64, seek_id: u32, timestamp: Duration) {
        let metadata = VideoFrameMetadata {
            timestamp,
            duration: Duration::from_milliseconds(100),
            size: IntSize::new(2, 2),
            bit_depth: 8,
            subsampling: Subsampling::yuv420(),
            color_metadata: ColorMetadata::default(),
            alpha_type: None,
            attached_alpha_bit_depth: None,
        };
        self.peer
            .post(client_messages::LendFrame {
                edge_id,
                lend_id,
                seek_id,
                metadata,
                pixels: create_test_frame_pixels(),
                attached_alpha_pixels: None,
            })
            .unwrap();
    }

    // Creates an edge whose sink ticks, and reads the messages that starting its input sends.
    fn create_ticking_edge(&mut self, clock: &AnchoredClock) -> (VideoSinkHandle, u64, VideoPresentationSink) {
        let handle = allocate_video_sink_handle();
        self.client.create_edge(handle).unwrap();
        let video_presentation_server::Message::CreateVideoEdge(create_video_edge) = self.next_message_from_client()
        else {
            panic!("Expected the edge to be asked for");
        };
        assert_eq!(create_video_edge.video_sink_handle, handle);
        let edge_id = create_video_edge.edge_id;

        self.peer
            .post(client_messages::SetSinkTicking { edge_id, ticking: true })
            .unwrap();
        self.peer
            .post(client_messages::VideoEdgeReady {
                edge_id,
                time_reader: clock.reader(),
            })
            .unwrap();
        let mut effects = self.take_effects_once_any().into_iter();
        let Some(VideoPresentationClientEffect::SinkReady {
            handle: ready_handle,
            sink,
        }) = effects.next()
        else {
            panic!("Expected the sink to be ready before anything else");
        };
        assert_eq!(ready_handle, handle);
        assert!(effects.all(|effect| matches!(
            effect,
            VideoPresentationClientEffect::Sink { handle: effect_handle, .. } if effect_handle == handle
        )));
        assert!(sink.is_ticking());

        let video_presentation_server::Message::RequestSeek(request_seek) = self.next_message_from_client() else {
            panic!("Expected the sink to seek its input as it starts ticking");
        };
        assert_eq!(request_seek.edge_id, edge_id);
        assert_eq!(request_seek.timestamp, Duration::zero());
        assert_eq!(request_seek.invalidate_held_data, InvalidateHeldData::No);
        assert_eq!(request_seek.newest_received_lend_id, 0);
        assert!(matches!(
            self.next_message_from_client(),
            video_presentation_server::Message::RequestStart(request_start) if request_start.edge_id == edge_id
        ));
        (handle, edge_id, sink)
    }
}

// Each edge keeps the frames it is lent, so a client that asks for edges without end is refused past the limit, until
// it releases one.
#[test]
fn video_presentation_client_limits_its_edges() {
    let mut test = TestClient::create();
    let client = &mut test.client;

    let mut handles = Vec::new();
    for _ in 0..VideoPresentationClientConnection::MAX_EDGE_COUNT {
        handles.push(allocate_video_sink_handle());
        assert!(client.create_edge(*handles.last().unwrap()).is_ok());
    }
    assert!(client.create_edge(allocate_video_sink_handle()).is_err());

    client.release_edge(*handles.first().unwrap());
    assert!(client.create_edge(allocate_video_sink_handle()).is_ok());
}

// The sink reports its size as it changes, and its status under the requested seek ID that the edge last brought,
// from a task of the event loop. What is left for the host comes out as effects.
#[test]
fn client_applies_the_effects_of_its_sinks() {
    let mut test = TestClient::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let (handle, edge_id, sink) = test.create_ticking_edge(&clock);

    test.lend_frame(edge_id, 1, 1, Duration::zero());
    let effects = test.take_effects_once_any();
    assert!(effects.iter().any(|effect| matches!(
        effect,
        VideoPresentationClientEffect::Sink {
            handle: effect_handle,
            effect: VideoPresentationSinkEffect::PresentNeeded,
        } if *effect_handle == handle
    )));
    assert_eq!(sink.current_frame().unwrap().timestamp(), Duration::zero());
    assert_eq!(sink.take_frame_counts().presented, 1);

    let video_presentation_server::Message::NotifySinkResize(notify_sink_resize) = test.next_message_from_client()
    else {
        panic!("Expected the size of the first frame");
    };
    assert_eq!(notify_sink_resize.edge_id, edge_id);
    assert_eq!((notify_sink_resize.width, notify_sink_resize.height), (2, 2));
    let video_presentation_server::Message::NotifySinkStatus(notify_sink_status) = test.next_message_from_client()
    else {
        panic!("Expected the status of the sink");
    };
    assert_eq!(notify_sink_status.edge_id, edge_id);
    assert_eq!(notify_sink_status.status, PipelineStatus::HaveData);
    assert_eq!(notify_sink_status.requested_seek_id, 0);

    test.peer
        .post(client_messages::SeekSink {
            edge_id,
            requested_seek_id: 7,
            invalidate_held_data: InvalidateHeldData::No,
        })
        .unwrap();
    let video_presentation_server::Message::NotifySinkStatus(notify_sink_status) = test.next_message_from_client()
    else {
        panic!("Expected the status of the sink after the seek");
    };
    assert_eq!(notify_sink_status.status, PipelineStatus::HaveData);
    assert_eq!(notify_sink_status.requested_seek_id, 7);

    let result = sink.update(MonotonicTime::now());
    assert!(!result.new_frame_available);
    assert!(result.effects.is_empty());
}

// A frame that the host still holds outlives its edge, and tells the server of its release from whichever thread
// drops it. A frame lent to an edge that is gone is released as it arrives.
#[test]
fn client_releases_frames_from_any_thread_after_their_edge_is_gone() {
    let mut test = TestClient::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let (handle, edge_id, sink) = test.create_ticking_edge(&clock);

    test.lend_frame(edge_id, 1, 1, Duration::zero());
    test.pump_until(|_| sink.current_frame().is_some());
    let frame = sink.current_frame().unwrap();

    test.client.release_edge(handle);
    drop(sink);
    let mut released_edge = false;
    while !released_edge {
        match test.next_message_from_client() {
            video_presentation_server::Message::ReleaseVideoEdge(release_video_edge) => {
                assert_eq!(release_video_edge.edge_id, edge_id);
                released_edge = true;
            }
            video_presentation_server::Message::ReleaseFrame(_) => panic!("The frame is still held"),
            _ => {}
        }
    }

    std::thread::spawn(move || drop(frame)).join().unwrap();
    let video_presentation_server::Message::ReleaseFrame(release_frame) = test.next_message_from_client() else {
        panic!("Expected the frame to be released");
    };
    assert_eq!((release_frame.edge_id, release_frame.lend_id), (edge_id, 1));

    test.lend_frame(edge_id, 2, 1, Duration::zero());
    let video_presentation_server::Message::ReleaseFrame(release_frame) = test.next_message_from_client() else {
        panic!("Expected the frame of the released edge to be released");
    };
    assert_eq!((release_frame.edge_id, release_frame.lend_id), (edge_id, 2));
}

// Once the connection has died, its sinks and the frames they hold reach nothing, on whichever thread they are used.
#[test]
fn a_dead_client_connection_is_not_reached_by_its_sinks_and_frames() {
    let mut test = TestClient::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let (_, edge_id, sink) = test.create_ticking_edge(&clock);

    test.lend_frame(edge_id, 1, 1, Duration::zero());
    test.pump_until(|_| sink.current_frame().is_some());
    let frame = sink.current_frame().unwrap();

    test.peer.close();
    test.pump_until(|test| test.is_closed);
    assert!(test.client.create_edge(allocate_video_sink_handle()).is_ok());

    assert!(sink.current_frame().is_some());
    let _ = sink.update(MonotonicTime::now());
    let _ = sink.catch_up_to_clock();
    test.pump();
    drop(sink);
    std::thread::spawn(move || drop(frame)).join().unwrap();
    drop(test);
}

// The host keeps the sink it was handed when a misbehaving server makes an edge ready again, so nothing that the
// replacement sink does reaches the host.
#[test]
fn a_sink_replacing_the_hosts_sink_hands_the_host_no_effects() {
    let mut test = TestClient::create();
    let clock = AnchoredClock::new(Duration::zero(), MediaTimeProgression::Stopped);
    let (_, edge_id, sink) = test.create_ticking_edge(&clock);

    test.peer
        .post(client_messages::VideoEdgeReady {
            edge_id,
            time_reader: clock.reader(),
        })
        .unwrap();
    assert!(matches!(
        test.next_message_from_client(),
        video_presentation_server::Message::RequestSeek(request_seek) if request_seek.edge_id == edge_id
    ));
    assert!(matches!(
        test.next_message_from_client(),
        video_presentation_server::Message::RequestStart(request_start) if request_start.edge_id == edge_id
    ));

    test.lend_frame(edge_id, 1, 1, Duration::zero());
    let video_presentation_server::Message::NotifySinkResize(notify_sink_resize) = test.next_message_from_client()
    else {
        panic!("Expected the replacement sink to present the frame");
    };
    assert_eq!(notify_sink_resize.edge_id, edge_id);
    test.pump();
    assert!(test.client.take_effects().is_empty());
    assert!(sink.current_frame().is_none());
}

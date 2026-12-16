/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use libcore_rust::test_support::ManuallyPumpedEventLoop;
use libipc_rust::{Connection, Dispatcher};
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::gfx::IntSize;
use libmedia_rust::ipc_types::video_presentation_client::{self, messages as client_messages};
use libmedia_rust::ipc_types::video_presentation_server;
use libmedia_rust::media_time::MediaTimeProgression;
use libmedia_rust::subsampling::Subsampling;
use libmedia_rust::test_support::{AnchoredClock, create_test_frame_pixels};
use libmedia_rust::video_frame_metadata::VideoFrameMetadata;
use libmedia_rust::video_sink_handle::allocate_video_sink_handle;
use std::sync::atomic::AtomicUsize;

type ClientEndpoint = video_presentation_client::Endpoint;
type ServerEndpoint = video_presentation_server::Endpoint;

// What the C++ host does with the effects: on PresentNeeded, it reports the sink's current frame and frame counts.
#[derive(Default)]
struct TestHost {
    sink: Option<Box<FfiVideoPresentationSink>>,
    presented_frames: Vec<(Duration, FfiVideoSinkFrameCounts)>,
}

unsafe extern "C" fn receive_effect(context: *mut c_void, effect: FfiVideoPresentationEffect) {
    // SAFETY: The test keeps its host alive for as long as the client can hand over effects.
    let host = unsafe { &*context.cast::<RefCell<TestHost>>() };
    let mut host = host.borrow_mut();
    match effect.kind {
        FfiVideoPresentationEffectKind::SinkReady => {
            // SAFETY: A SinkReady effect hands over its sink.
            host.sink = Some(unsafe { Box::from_raw(effect.sink) });
        }
        FfiVideoPresentationEffectKind::PresentNeeded => {
            let sink = host.sink.as_ref().unwrap();
            let frame = compositor_video_presentation_sink_current_frame(sink);
            assert!(!frame.is_null());
            // SAFETY: The frame was handed over with one reference.
            let frame = unsafe { Arc::from_raw(frame) };
            let frame_counts = compositor_video_presentation_sink_take_frame_counts(sink);
            host.presented_frames.push((frame.timestamp(), frame_counts));
        }
        FfiVideoPresentationEffectKind::FreshnessChanged => {}
    }
}

// Notes how many messages had arrived when the IO thread last posted the task that dispatches them.
struct ArrivalCountingEventLoop {
    event_loop: Arc<ManuallyPumpedEventLoop>,
    // The IO thread shows the observer what arrives before it asks for the dispatch of it.
    observed_message_count: Arc<AtomicUsize>,
    arrived_message_count: Arc<AtomicUsize>,
}

impl EventLoop for ArrivalCountingEventLoop {
    fn post(&self, task: EventLoopTask) -> bool {
        let posted = self.event_loop.post(task);
        // The test pumps as soon as it sees the count, so the task has to be posted by then.
        if std::thread::current().id() != self.event_loop.thread() {
            let observed_message_count = self.observed_message_count.load(Ordering::Acquire);
            self.arrived_message_count
                .store(observed_message_count, Ordering::Release);
        }
        posted
    }

    fn post_after(&self, delay: Duration, task: EventLoopTask) {
        self.event_loop.post_after(delay, task);
    }

    fn thread(&self) -> ThreadId {
        self.event_loop.thread()
    }
}

struct TestClient {
    client: Rc<HostedClient>,
    host: Box<RefCell<TestHost>>,
    arrived_message_count: Arc<AtomicUsize>,
    dispatched_message_count: Cell<usize>,
    event_loop: Arc<ManuallyPumpedEventLoop>,
    peer: Arc<Connection<ServerEndpoint, ClientEndpoint>>,
    peer_dispatcher: Dispatcher<ServerEndpoint, ClientEndpoint>,
}

impl TestClient {
    fn create() -> Self {
        let (transport, peer_handle) = Transport::create_paired().unwrap();
        let (peer, peer_dispatcher) = Connection::new(Transport::from_handle(peer_handle).unwrap(), |_| {});
        let event_loop = ManuallyPumpedEventLoop::create();
        let observed_message_count = Arc::new(AtomicUsize::new(0));
        let observer = Box::new({
            let observed_message_count = observed_message_count.clone();
            move |bytes: &[u8]| {
                if !bytes.is_empty() {
                    observed_message_count.fetch_add(1, Ordering::AcqRel);
                }
            }
        });
        drop(transport.set_incoming_message_observer(Some(observer)));
        let arrived_message_count = Arc::new(AtomicUsize::new(0));
        let next_sender_id = AtomicU64::new(1);
        let host = Box::new(RefCell::new(TestHost::default()));
        let client = HostedClient::create(
            &EventLoopHandle::new(Arc::new(ArrivalCountingEventLoop {
                event_loop: event_loop.clone(),
                observed_message_count,
                arrived_message_count: arrived_message_count.clone(),
            })),
            transport,
            Box::new(move || next_sender_id.fetch_add(1, Ordering::Relaxed)),
            FfiVideoPresentationEffectReceiver {
                context: std::ptr::from_ref(host.as_ref()).cast_mut().cast(),
                receive: receive_effect,
            },
        );
        Self {
            client,
            host,
            arrived_message_count,
            dispatched_message_count: Cell::new(0),
            event_loop,
            peer,
            peer_dispatcher,
        }
    }

    // Has the event loop dispatch the next message_count messages together, once all of them have arrived.
    fn dispatch_together(&self, message_count: usize) {
        let expected_message_count = self.dispatched_message_count.get() + message_count;
        self.dispatched_message_count.set(expected_message_count);
        let deadline = MonotonicTime::now() + Duration::from_seconds(10);
        while self.arrived_message_count.load(Ordering::Acquire) < expected_message_count {
            assert!(MonotonicTime::now() < deadline);
            std::thread::yield_now();
        }
        assert_eq!(
            self.arrived_message_count.load(Ordering::Acquire),
            expected_message_count
        );
        assert!(self.event_loop.pump() > 0);
    }

    fn next_message_from_client(&mut self) -> video_presentation_server::Message {
        let deadline = MonotonicTime::now() + Duration::from_seconds(10);
        loop {
            if let Some(message) = self.peer_dispatcher.next_message().unwrap() {
                return message;
            }
            assert!(MonotonicTime::now() < deadline);
            self.event_loop.pump();
            std::thread::yield_now();
        }
    }

    fn lend_frame(&self, edge_id: u64, lend_id: u64, timestamp: Duration) {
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
                seek_id: 1,
                metadata,
                pixels: create_test_frame_pixels(),
                attached_alpha_pixels: None,
            })
            .unwrap();
    }
}

// A frame that one message makes due is reported before the next message presents another frame. The report carries
// the frame counts as of the first frame.
#[test]
fn each_lent_frame_in_one_arrival_is_reported_as_presented() {
    let mut test = TestClient::create();
    let clock = AnchoredClock::new(Duration::from_milliseconds(50), MediaTimeProgression::Stopped);

    let handle = allocate_video_sink_handle();
    test.client.connection.borrow_mut().create_edge(handle).unwrap();
    let video_presentation_server::Message::CreateVideoEdge(create_video_edge) = test.next_message_from_client() else {
        panic!("Expected the edge to be asked for");
    };
    let edge_id = create_video_edge.edge_id;
    test.peer
        .post(client_messages::SetSinkTicking { edge_id, ticking: true })
        .unwrap();
    test.peer
        .post(client_messages::VideoEdgeReady {
            edge_id,
            time_reader: clock.reader(),
        })
        .unwrap();
    test.dispatch_together(2);
    assert!(test.host.borrow().sink.is_some());
    assert!(matches!(
        test.next_message_from_client(),
        video_presentation_server::Message::RequestSeek(_)
    ));
    assert!(matches!(
        test.next_message_from_client(),
        video_presentation_server::Message::RequestStart(_)
    ));

    test.lend_frame(edge_id, 1, Duration::zero());
    test.lend_frame(edge_id, 2, Duration::from_milliseconds(40));
    test.dispatch_together(2);

    let presented_frames = std::mem::take(&mut test.host.borrow_mut().presented_frames);
    assert_eq!(
        presented_frames,
        [
            (
                Duration::zero(),
                FfiVideoSinkFrameCounts {
                    presented: 1,
                    dropped: 0
                }
            ),
            (
                Duration::from_milliseconds(40),
                FfiVideoSinkFrameCounts {
                    presented: 1,
                    dropped: 0
                }
            ),
        ]
    );

    test.host.borrow_mut().sink = None;
    test.client.effect_receiver.set(None);
}
